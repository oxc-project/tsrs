//! A build handle keeps its most recent program graph for clean requests.
//! The system and the parsed options can be reused across builds. Tasks,
//! source files, diagnostics and checker records all belong to one build.
#![forbid(unsafe_code)]
#![expect(
    clippy::future_not_send,
    clippy::mem_forget,
    reason = "ouroboros generates unused async constructors and moves the pinned owner during teardown"
)]

use super::{
    ApiBuildSystem, ApiOrchestrator, BuildOutcome, Context, diagnostic_view_response, outcome,
};
use std::sync::Arc;
use tsrs_compiler::{ProgramDb, ProgramStorage};
use tsrs_tsoptions::{ConfigStorage, ParsedBuildCommandLine};

#[ouroboros::self_referencing]
pub(super) struct BuildGraph {
    system: Arc<ApiBuildSystem>,
    #[borrows(system)]
    #[not_covariant]
    config: ConfigStorage<'this>,
    #[borrows(config)]
    #[not_covariant]
    program: ProgramStorage<'this>,
    #[borrows(system, program)]
    #[not_covariant]
    tasks: (ProgramDb<'this>, ApiOrchestrator<'this>),
}

impl BuildGraph {
    pub(super) fn create(
        system: Arc<ApiBuildSystem>,
        command: &ParsedBuildCommandLine<'_>,
    ) -> Self {
        BuildGraphBuilder {
            system,
            config_builder: |_| ConfigStorage::new(),
            program_builder: |config| ProgramStorage::new(config),
            tasks_builder: |sys, db| {
                (
                    db,
                    ApiOrchestrator::new(
                        db,
                        Arc::<ApiBuildSystem>::clone(sys),
                        Arc::new(command.for_execution()),
                    ),
                )
            },
        }
        .build()
    }

    pub(super) fn build(
        &mut self,
        ctx: &Context,
        project: &str,
        only_references: bool,
    ) -> BuildOutcome {
        self.with_tasks_mut(|(db, tasks)| {
            outcome(tasks.build(db, ctx, project, only_references, diagnostic_view_response))
        })
    }

    pub(super) fn clean(
        &mut self,
        ctx: &Context,
        project: &str,
        only_references: bool,
    ) -> BuildOutcome {
        self.with_tasks_mut(|(db, tasks)| {
            outcome(tasks.clean(db, ctx, project, only_references, diagnostic_view_response))
        })
    }
}
