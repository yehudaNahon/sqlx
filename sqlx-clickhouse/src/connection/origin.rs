use sqlx_core::sql_str::AssertSqlSafe;

use crate::column::{ClickHouseColumn, ColumnOrigin, TableColumn};
use crate::error::Error;
use crate::executor::Executor;
use crate::protocol::bind;
use crate::protocol::sql::{self, StatementKind};
use crate::row::Row;
use crate::ClickHouseConnection;

impl ClickHouseConnection {
    /// Find the table of each column, if the server can analyze the query. In a transaction, this does
    /// nothing, because an error would roll back the transaction.
    pub(super) async fn resolve_origins(
        &mut self,
        query: &str,
        columns: &mut [ClickHouseColumn],
    ) -> Result<(), Error> {
        let query = bind::with_example_values(query, &[]);
        let [query] = sql::split(&query)[..] else {
            return Ok(());
        };
        if sql::kind(query) != StatementKind::Select || self.inner.transaction.is_open() {
            return Ok(());
        }

        let explain = format!(
            "SELECT currentDatabase(), explain FROM (EXPLAIN QUERY TREE passes = 1 {query}\n)"
        );
        let rows = match self.fetch_all(AssertSqlSafe(explain)).await {
            Ok(rows) => rows,
            Err(Error::Database(_)) => return Ok(()),
            Err(error) => return Err(error),
        };
        let lines = rows
            .iter()
            .map(|row| row.try_get(1))
            .collect::<Result<Vec<&str>, _>>()?;
        let tree = QueryTree::new(&lines);

        for column in columns {
            column.origin =
                tree.origin(0, column.ordinal)
                    .map_or(ColumnOrigin::Expression, |(table, name)| {
                        let database: &str = rows[0].get(0);
                        let table = table
                            .strip_prefix(database)
                            .and_then(|table| table.strip_prefix('.'))
                            .unwrap_or(table);
                        ColumnOrigin::Table(TableColumn {
                            table: table.into(),
                            name: name.into(),
                        })
                    });
        }
        Ok(())
    }
}

/// The output of `EXPLAIN QUERY TREE`, where the indentation shows the level of a node.
struct QueryTree<'a> {
    nodes: Vec<(usize, &'a str)>,
}

impl<'a> QueryTree<'a> {
    fn new(lines: &[&'a str]) -> Self {
        let nodes = lines
            .iter()
            .map(|line| {
                let node = line.trim_start_matches(' ');
                (line.len() - node.len(), node)
            })
            .collect();
        Self { nodes }
    }

    fn children(&self, parent: usize) -> impl Iterator<Item = (usize, &'a str)> + '_ {
        let level = self.nodes[parent].0;
        self.nodes
            .iter()
            .enumerate()
            .skip(parent + 1)
            .take_while(move |(_, (depth, _))| *depth > level)
            .filter(move |(_, (depth, _))| *depth == level + 2)
            .map(|(index, (_, node))| (index, *node))
    }

    fn child(&self, parent: usize, name: &str) -> Option<usize> {
        self.children(parent)
            .find(|(_, node)| *node == name)
            .map(|(index, _)| index)
    }

    /// Get the table and the name of a result column of a query, through its subqueries.
    fn origin(&self, query: usize, ordinal: usize) -> Option<(&'a str, &'a str)> {
        let (list, _) = self.children(self.child(query, "PROJECTION")?).next()?;
        let (_, column) = self.children(list).nth(ordinal)?;
        let (_, column) = column
            .strip_prefix("COLUMN ")?
            .split_once(", column_name: ")?;
        let (column, source) = column.rsplit_once(", source_id: ")?;
        let (name, ty) = column.rsplit_once(", result_type: ")?;

        let (source, node, attributes) =
            self.nodes.iter().enumerate().find_map(|(i, (_, n))| {
                let (kind, attributes) = n.split_once(" id: ")?;
                let (id, attributes) = attributes.split_once(", ")?;
                (id == source).then_some((i, kind, attributes))
            })?;
        match node {
            "TABLE" => {
                let (_, table) = attributes.split_once("table_name: ")?;
                Some((table.split(", ").next()?, name))
            }
            "QUERY" => {
                let columns = self.child(source, "PROJECTION COLUMNS")?;
                let ordinal = self
                    .children(columns)
                    .position(|(_, column)| column.strip_prefix(name) == Some(&format!(" {ty}")))?;
                self.origin(source, ordinal)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_table_of_columns() {
        let lines: Vec<_> = r"QUERY id: 0
  PROJECTION COLUMNS
    x UInt64
    length(text) UInt64
    name String
  PROJECTION
    LIST id: 1, nodes: 3
      COLUMN id: 2, column_name: id, result_type: UInt64, source_id: 3
      FUNCTION id: 4, function_name: length, function_type: ordinary, result_type: UInt64
        ARGUMENTS
          LIST id: 5, nodes: 1
            COLUMN id: 6, column_name: text, result_type: String, source_id: 3
      COLUMN id: 7, column_name: name, result_type: String, source_id: 8
  JOIN TREE
    JOIN id: 9, strictness: ALL, kind: INNER
      LEFT TABLE EXPRESSION
        TABLE id: 3, alias: __table1, table_name: db.tweet, final: 1
      RIGHT TABLE EXPRESSION
        QUERY id: 8, alias: __table2, is_subquery: 1
          PROJECTION COLUMNS
            id UInt64
            name String
          PROJECTION
            LIST id: 10, nodes: 2
              COLUMN id: 11, column_name: id, result_type: UInt64, source_id: 12
              COLUMN id: 13, column_name: full name, result_type: String, source_id: 12
          JOIN TREE
            TABLE id: 12, alias: __table3, table_name: other.user"
            .lines()
            .collect();
        let tree = QueryTree::new(&lines);
        assert_eq!(tree.origin(0, 0), Some(("db.tweet", "id")));
        assert_eq!(tree.origin(0, 1), None);
        assert_eq!(tree.origin(0, 2), Some(("other.user", "full name")));
        assert_eq!(tree.origin(0, 3), None);
    }

    #[test]
    fn does_not_know_the_table_of_a_union() {
        let lines = ["UNION id: 0, union_mode: UNION_ALL", "  QUERIES"];
        assert_eq!(QueryTree::new(&lines).origin(0, 0), None);
        assert_eq!(QueryTree::new(&[""]).origin(0, 0), None);
    }
}
