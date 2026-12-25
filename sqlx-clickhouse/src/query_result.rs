/// Implementation of [`Database::QueryResult`][crate::database::Database::QueryResult] for
/// ClickHouse.
#[derive(Debug, Default, Clone)]
pub struct ClickHouseQueryResult {
    pub(crate) rows_affected: u64,
    pub(crate) query_id: Option<String>,
}

impl ClickHouseQueryResult {
    /// The number of rows that the statement wrote, including the rows of materialized views.
    ///
    /// The result is 0 if ClickHouse does not report the number: for `ALTER … DELETE`,
    /// `ALTER … UPDATE` and `DELETE`, for an asynchronous insert with `wait_for_async_insert=0`, and
    /// for all asynchronous inserts on servers older than 26.3.
    pub fn rows_affected(&self) -> u64 {
        self.rows_affected
    }

    /// The identifier of the query, for example to find it in `system.query_log`.
    pub fn query_id(&self) -> Option<&str> {
        self.query_id.as_deref()
    }
}

impl Extend<ClickHouseQueryResult> for ClickHouseQueryResult {
    fn extend<T: IntoIterator<Item = ClickHouseQueryResult>>(&mut self, iter: T) {
        for result in iter {
            self.rows_affected += result.rows_affected;
            self.query_id = result.query_id;
        }
    }
}
