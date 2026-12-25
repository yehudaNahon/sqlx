use clap::{Parser, Subcommand};
use sqlx::clickhouse::ClickHousePool;
use std::env;
use uuid::Uuid;

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    cmd: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    Add { description: String },
    Done { id: Uuid },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let pool = ClickHousePool::connect(&env::var("DATABASE_URL")?).await?;

    match args.cmd {
        Some(Command::Add { description }) => {
            println!("Adding new todo with description '{description}'");
            let todo_id = add_todo(&pool, description).await?;
            println!("Added new todo with id {todo_id}");
        }
        Some(Command::Done { id }) => {
            println!("Marking todo {id} as done");
            if complete_todo(&pool, id).await? {
                println!("Todo {id} is marked as done");
            } else {
                println!("Invalid id {id}");
            }
        }
        None => {
            println!("Printing list of all todos");
            list_todos(&pool).await?;
        }
    }

    Ok(())
}

async fn add_todo(pool: &ClickHousePool, description: String) -> anyhow::Result<Uuid> {
    // ClickHouse does not generate or return IDs, so the client makes them.
    let todo_id = Uuid::now_v7();

    sqlx::query!(
        "INSERT INTO todos (id, description) VALUES (?, ?)",
        todo_id,
        description
    )
    .execute(pool)
    .await?;

    Ok(todo_id)
}

async fn complete_todo(pool: &ClickHousePool, id: Uuid) -> anyhow::Result<bool> {
    // `ReplacingMergeTree` keeps the row with the highest revision for each ID,
    // so an update is an insert of a new revision.
    let rows_affected = sqlx::query!(
        r#"
INSERT INTO todos (id, description, done, revision)
SELECT id, description, true, revision + 1
FROM todos FINAL
WHERE id = ?
        "#,
        id
    )
    .execute(pool)
    .await?
    .rows_affected();

    Ok(rows_affected > 0)
}

async fn list_todos(pool: &ClickHousePool) -> anyhow::Result<()> {
    let recs = sqlx::query!(
        r#"
SELECT id, description, done
FROM todos FINAL
ORDER BY id
        "#
    )
    .fetch_all(pool)
    .await?;

    for rec in recs {
        println!(
            "- [{}] {}: {}",
            if rec.done { "x" } else { " " },
            rec.id,
            &rec.description,
        );
    }

    Ok(())
}
