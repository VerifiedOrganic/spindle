//! Error helpers for the SQLite backend.
//!
//! Repository operations use `anyhow::Result`. SQL context helpers annotate
//! driver failures, and typed continuity errors identify invalid package items
//! that an authoring run can send back for repair.

use anyhow::Context;

/// Extension trait to attach a SQL-aware context message to a rusqlite result.
///
/// Use at the boundary where a prepared statement is executed so that the
/// query identifier surfaces in error chains:
///
/// ```ignore
/// stmt.query_row([&id], Character::try_from)
///     .with_sql_context("character::get_by_id")?;
/// ```
pub trait SqlResultExt<T> {
    fn with_sql_context(self, op: &'static str) -> anyhow::Result<T>;
}

impl<T> SqlResultExt<T> for Result<T, rusqlite::Error> {
    fn with_sql_context(self, op: &'static str) -> anyhow::Result<T> {
        self.with_context(|| format!("sqlite operation `{op}` failed"))
    }
}

impl<T> SqlResultExt<T> for Result<T, tokio_rusqlite::Error> {
    fn with_sql_context(self, op: &'static str) -> anyhow::Result<T> {
        self.with_context(|| format!("sqlite (async) operation `{op}` failed"))
    }
}

/// A deterministic defect in a continuity item. SQLite may abort the enclosing
/// transaction, and an authoring run can request a replacement package.
#[derive(Debug, thiserror::Error)]
pub enum InvalidContinuityItem {
    #[error("character not found: {0}")]
    CharacterNotFound(String),
    #[error("character '{character_id}' does not belong to project '{project_id}'")]
    CharacterOutsideProject {
        character_id: String,
        project_id: String,
    },
    #[error("relationship characters must belong to the same project")]
    RelationshipOutsideProject,
    #[error("scene does not belong to the same project as the characters")]
    RelationshipOutsideSceneProject,
    #[error(transparent)]
    InvalidFact(anyhow::Error),
    #[error("superseded canonical_fact '{0}' not found")]
    SupersededFactNotFound(String),
    #[error(
        "superseded canonical_fact '{fact_id}' does not belong to branch '{branch_id}' or its ancestors"
    )]
    SupersededFactOutsideBranch { fact_id: String, branch_id: String },
}

impl InvalidContinuityItem {
    pub fn diagnosis(&self) -> &'static str {
        match self {
            Self::CharacterNotFound(_)
            | Self::CharacterOutsideProject { .. }
            | Self::RelationshipOutsideProject
            | Self::RelationshipOutsideSceneProject => "invalid character reference",
            Self::InvalidFact(_)
            | Self::SupersededFactNotFound(_)
            | Self::SupersededFactOutsideBranch { .. } => "invalid canonical fact",
        }
    }
}
