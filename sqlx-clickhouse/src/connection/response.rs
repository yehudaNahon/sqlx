//! Decodes response bodies.

use std::cmp;
use std::io;

use bytes::{Bytes, BytesMut};
use memchr::memmem;
use sqlx_core::HashMap;

use super::http::HttpStream;
use crate::column::Columns;
use crate::error::Error;
use crate::protocol::reader::{ReadError, ReadResult, Reader, JSON_ERROR};
use crate::type_info::{ClickHouseTypeInfo, TypeKind};
use crate::{ClickHouseDatabaseError, ClickHouseRow};

/// An exception text is not longer than this. More data after a marker that is not unique shows
/// that the marker is a part of a value.
const MAX_EXCEPTION_LEN: usize = 64 * 1024;

/// Above this size, the reader waits for more data before it reads an incomplete value again.
const LARGE_VALUE_LEN: usize = 1024 * 1024;

const EXCEPTION: &str = "__exception__\r\n";

/// Finds the text of an exception that occurs after the server sent the status of the response. The
/// server appends the text to the data and then closes the connection. New versions add a random
/// tag, which they also send in a header.
struct ExceptionMarker {
    text: Vec<u8>,
    tag: Option<String>,
}

/// The start of a marker, or the length of the data before the possible start of one.
enum Scan {
    Data(usize),
    Marker(usize),
}

impl ExceptionMarker {
    fn new(tag: Option<String>) -> Self {
        let text = match &tag {
            Some(tag) => format!("\r\n{EXCEPTION}{tag}\r\n"),
            None => format!("{EXCEPTION}Code: "),
        };
        Self {
            text: text.into_bytes(),
            tag,
        }
    }

    fn scan(&self, data: &[u8]) -> Scan {
        let mut start = 0;
        while let Some(index) = memmem::find(&data[start..], &self.text) {
            let index = start + index;
            if self.tag.is_some() || data.len() - index <= MAX_EXCEPTION_LEN {
                return Scan::Marker(index);
            }
            start = index + 1;
        }
        let partial = (1..self.text.len())
            .rev()
            .find(|len| data[start..].ends_with(&self.text[..*len]))
            .unwrap_or(0);
        Scan::Data(data.len() - partial)
    }

    /// Get the exception. Its text ends with the length, the tag and the marker.
    fn error(&self, data: &[u8]) -> Option<Error> {
        let Scan::Marker(index) = self.scan(data) else {
            return None;
        };
        let text = String::from_utf8_lossy(&data[index..]);
        let mut message = &text[text.find("Code: ").unwrap_or(0)..];
        if let Some(tag) = &self.tag {
            if let Some((rest, _)) = message.rsplit_once(&format!(" {tag}\r\n")) {
                message = rest.rsplit_once('\n').map_or(rest, |(message, _)| message);
            }
        }
        Some(ClickHouseDatabaseError::parse(message).into())
    }
}

/// The body of a response, without the text of an exception.
///
/// The first `visible` bytes of `buf` are not a part of an exception.
pub(crate) struct BodyReader {
    marker: ExceptionMarker,
    buf: BytesMut,
    visible: usize,
    at_end: bool,
}

impl BodyReader {
    pub(super) fn new(exception_tag: Option<String>) -> Self {
        Self {
            marker: ExceptionMarker::new(exception_tag),
            buf: BytesMut::new(),
            visible: 0,
            at_end: false,
        }
    }

    /// Wait for more visible data. Returns `false` at the end of the body.
    async fn fill(&mut self, http: &mut HttpStream) -> Result<bool, Error> {
        let before = self.visible;
        while self.visible == before {
            if self.at_end {
                return Ok(false);
            }
            match http.data().await {
                Ok(Some(data)) => {
                    self.buf.extend_from_slice(&data);
                    let (Scan::Data(len) | Scan::Marker(len)) =
                        self.marker.scan(&self.buf[self.visible..]);
                    self.visible += len;
                }
                Ok(None) => {
                    if self.marker.tag.is_some() {
                        if let Some(error) = self.marker.error(&self.buf[self.visible..]) {
                            return Err(error);
                        }
                    }
                    self.visible = self.buf.len();
                    self.at_end = true;
                }
                Err(error) => {
                    return Err(self
                        .marker
                        .error(&self.buf[self.visible..])
                        .unwrap_or(error));
                }
            }
        }
        Ok(true)
    }

    /// Get the next part of the body, or `None` at the end.
    pub(super) async fn chunk(&mut self, http: &mut HttpStream) -> Result<Option<Bytes>, Error> {
        if self.visible == 0 && !self.fill(http).await? {
            return Ok(None);
        }
        let len = std::mem::take(&mut self.visible);
        Ok(Some(self.buf.split_to(len).freeze()))
    }

    /// Run `read` until it has sufficient data. Returns `None` if there is no data.
    async fn read<T>(
        &mut self,
        http: &mut HttpStream,
        mut read: impl FnMut(&[u8]) -> ReadResult<T>,
    ) -> Result<Option<T>, Error> {
        if self.visible == 0 && !self.fill(http).await? {
            return Ok(None);
        }
        loop {
            match read(&self.buf[..self.visible]) {
                Ok(value) => return Ok(Some(value)),
                Err(ReadError::Invalid(message)) => return Err(Error::Protocol(message)),
                Err(error @ ReadError::Incomplete(missing)) => {
                    let missing = if self.visible > LARGE_VALUE_LEN {
                        cmp::max(missing, self.visible / 2)
                    } else {
                        missing
                    };
                    let before = self.visible;
                    let target = self.visible.saturating_add(missing);
                    while self.visible < target && self.fill(http).await? {}
                    if self.visible == before {
                        return Err(Error::Io(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            error,
                        )));
                    }
                }
            }
        }
    }

    fn consume(&mut self, len: usize) -> Bytes {
        self.visible -= len;
        self.buf.split_to(len).freeze()
    }
}

/// Reads the rows of a body in the `RowBinaryWithNamesAndTypes` format.
///
/// `ends` has the end of each complete column of a row that needs more data.
pub(super) struct RowReader {
    body: BodyReader,
    pub(super) columns: Columns,
    json_is_text: bool,
    ends: Vec<usize>,
}

impl RowReader {
    pub(super) async fn new(
        mut body: BodyReader,
        json_is_text: bool,
        http: &mut HttpStream,
    ) -> Result<Self, Error> {
        let mut known_types = HashMap::new();
        let header = body
            .read(http, |data| read_header(data, &mut known_types))
            .await?;
        let columns = match header {
            Some((columns, len)) => {
                body.consume(len);
                columns
            }
            None => Columns::default(),
        };

        for column in columns.columns.iter() {
            if !json_is_text && column.type_info.contains(&|kind| *kind == TypeKind::Json) {
                return Err(err_protocol!(
                    "cannot decode the column {:?}: {JSON_ERROR}",
                    &*column.name
                ));
            }
        }
        let mut sizes = columns.columns.iter().map(|c| c.type_info.fixed_size());
        let has_no_data = !columns.columns.is_empty() && sizes.all(|size| size == Some(0));
        if has_no_data {
            return Err(err_protocol!(
                "cannot count the rows of a result that has only empty tuples"
            ));
        }

        Ok(Self {
            body,
            columns,
            json_is_text,
            ends: Vec::new(),
        })
    }

    pub(super) async fn next(
        &mut self,
        http: &mut HttpStream,
    ) -> Result<Option<ClickHouseRow>, Error> {
        let Self {
            body,
            columns,
            json_is_text,
            ends,
        } = self;

        let read_row = |data: &[u8]| {
            for column in &columns.columns[ends.len()..] {
                let mut reader = Reader::new(&data[ends.last().copied().unwrap_or(0)..]);
                reader.json_is_text = *json_is_text;
                reader.skip(&column.type_info)?;
                ends.push(data.len() - reader.remaining());
            }
            Ok(())
        };
        if body.read(http, read_row).await?.is_none() {
            return Ok(None);
        }

        let ends = std::mem::replace(ends, Vec::with_capacity(columns.columns.len()));
        match ends.last() {
            None | Some(0) => Err(err_protocol!(
                "received data for a result that has no data in its columns"
            )),
            Some(len) => Ok(Some(ClickHouseRow {
                columns: columns.clone(),
                data: body.consume(*len),
                ends: ends.into_boxed_slice(),
            })),
        }
    }
}

/// Read the names and the types of the columns. The name of an expression contains the text of its
/// constants, which can be any bytes.
fn read_header(
    data: &[u8],
    known_types: &mut HashMap<String, ClickHouseTypeInfo>,
) -> ReadResult<(Columns, usize)> {
    let mut reader = Reader::new(data);
    let count = reader.varint()?;

    let mut names = Vec::new();
    for _ in 0..count {
        names.push(String::from_utf8_lossy(reader.bytes()?).into_owned());
    }

    let mut types = Vec::new();
    for _ in 0..count {
        let name = reader.string()?;
        let ty = match known_types.get(&name) {
            Some(ty) => ty.clone(),
            None => {
                let ty: ClickHouseTypeInfo = name
                    .parse()
                    .map_err(|e: Error| ReadError::Invalid(e.to_string()))?;
                known_types.insert(name, ty.clone());
                ty
            }
        };
        types.push(ty);
    }

    let columns = Columns::new(names.into_iter().zip(types));
    Ok((columns, data.len() - reader.remaining()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visible(marker: &ExceptionMarker, data: &[u8]) -> usize {
        let (Scan::Data(len) | Scan::Marker(len)) = marker.scan(data);
        len
    }

    #[test]
    fn finds_tagged_exceptions() {
        let marker = ExceptionMarker::new(Some("abcd".into()));
        let data = b"rows\r\n__exception__\r\nabcd\r\nCode: 395. DB::Exception: boom: \
            while executing. (SOME_NAME) (version 26.12.6.9 (official build))\n85 abcd\r\n\
            __exception__\r\n";
        assert_eq!(visible(&marker, data), 4);

        let error = marker.error(data).unwrap();
        let error = error.as_database_error().unwrap();
        assert_eq!(error.message(), "boom: while executing.");
        assert_eq!(error.code().as_deref(), Some("395"));
    }

    #[test]
    fn ignores_markers_with_a_different_tag() {
        let marker = ExceptionMarker::new(Some("abcd".into()));
        let data = b"\r\n__exception__\r\nabce\r\nCode: 1";
        assert_eq!(visible(&marker, data), data.len());
        assert!(marker.error(data).is_none());
    }

    #[test]
    fn holds_partial_markers_back() {
        let marker = ExceptionMarker::new(None);
        assert_eq!(visible(&marker, b"row__exc"), 3);
        assert_eq!(visible(&marker, b"row__exc__"), 8);
        assert_eq!(visible(&marker, b"row__excite"), 11);
    }

    #[test]
    fn finds_exceptions_without_a_tag() {
        let marker = ExceptionMarker::new(None);
        let data = b"row__exception__\r\nCode: 395. DB::Exception: boom. (X) (version 25.8)";
        assert_eq!(visible(&marker, data), 3);
        let error = marker.error(data).unwrap();
        assert_eq!(error.as_database_error().unwrap().message(), "boom.");
    }

    #[test]
    fn accepts_the_text_of_a_marker_as_data() {
        let marker = ExceptionMarker::new(None);
        let mut data = b"__exception__\r\nCode: ".to_vec();
        data.resize(data.len() + MAX_EXCEPTION_LEN, b'x');
        assert_eq!(visible(&marker, &data), data.len());
    }
}
