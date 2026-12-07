//! Computer-based tests: exams and question bank, the exam runner, live monitor and grading.

pub mod crud;
pub mod grader;
pub mod results;
pub mod runner;
pub mod seeded_shuffle;

use axum::Router;

use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().merge(crud::routes()).merge(runner::routes())
}
