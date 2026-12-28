use rustc_hash::FxHashMap;
use std::sync::Arc;
use std::sync::Mutex;
use tsrs_execute::build::buildtask::BuildTask;
use tsrs_execute::tsc::SystemRef;

use tsrs_execute::build::buildtask::UpstreamTask;
use tsrs_execute::build::orchestrator::*;

#[test]
fn schedules_full_selected_and_references_only_graphs_by_dependency_depth() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let sys = Arc::new(tsrs_execute::sys::new_system());
    let host = tsrs_execute::execute::parse_config_host(&*sys);
    let command = Arc::new(tsrs_tsoptions::parse_build_command_line(
        db,
        &["--build".into(), "--builders".into(), "1".into()],
        &host,
    ));
    let orchestrator =
        new_orchestrator(db, Options { sys: SystemRef::Shared(sys), command, testing: None });

    let names = ["Leaf", "Middle", "Independent", "Root", "Other"];
    let mut tasks = FxHashMap::default();
    for name in names {
        let config = format!("/project/{name}/tsconfig.json");
        let task = Arc::new(BuildTask::new(config.clone(), true));
        orchestrator.tasks.lock().unwrap().insert(orchestrator.to_path(&config), Arc::clone(&task));
        tasks.insert(name, task);
        orchestrator.order.lock().unwrap().push(config);
    }
    tasks["Middle"]
        .up_stream
        .lock()
        .unwrap()
        .push(UpstreamTask { task: Arc::clone(&tasks["Leaf"]), ref_index: 0 });
    tasks["Root"].up_stream.lock().unwrap().extend([
        UpstreamTask { task: Arc::clone(&tasks["Middle"]), ref_index: 0 },
        UpstreamTask { task: Arc::clone(&tasks["Independent"]), ref_index: 1 },
    ]);

    let ctx = tsrs_compiler::Context::default();
    let full = orchestrator.order();
    let selected = full[..4].to_vec();
    let references = full[..3].to_vec();
    let project_names = |order: Vec<String>| -> Vec<String> {
        order.iter().map(|config| config.split('/').nth(2).unwrap().to_string()).collect()
    };
    assert_eq!(
        project_names(orchestrator.compute_schedule_order(&ctx, &full)),
        ["Leaf", "Independent", "Other", "Middle", "Root"]
    );
    assert_eq!(
        project_names(orchestrator.compute_schedule_order(&ctx, &selected)),
        ["Leaf", "Independent", "Middle", "Root"]
    );
    let schedule = orchestrator.compute_schedule_order(&ctx, &references);
    assert_eq!(project_names(schedule.clone()), ["Leaf", "Independent", "Middle"]);

    // A single builder takes exactly the selected projects in their computed order.
    let dispatched = Mutex::new(Vec::new());
    orchestrator.range_tasks(&schedule, &|_, task| {
        dispatched.lock().unwrap().push(task.config.clone());
    });
    assert_eq!(project_names(dispatched.into_inner().unwrap()), ["Leaf", "Independent", "Middle"]);
    assert_eq!(project_names(orchestrator.order()), names);
    let leaf = Arc::downgrade(&tasks["Leaf"]);
    drop(tasks);
    drop(orchestrator);
    assert!(leaf.upgrade().is_none());
}
