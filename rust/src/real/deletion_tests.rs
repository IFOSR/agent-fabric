#[cfg(unix)]
#[test]
fn permanent_deletion_terminates_runtime_and_rejects_resume() {
    use std::os::unix::fs::PermissionsExt;
    let (mut state, id) = setup("bank-credit-research", "task_runtime_delete");
    main_execution(&state, &id);
    let script = state.config.data_dir.join("mock-pi.sh");
    std::fs::write(&script, "#!/bin/sh\nsleep 300 &\nwait\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut config = (*state.config).clone();
    config.pi.command = script.to_string_lossy().into_owned();
    config.pi.extension_path = repo_root()
        .join("rust/pi-extension/af-extension.cjs")
        .to_string_lossy()
        .into_owned();
    state.config = Arc::new(config);
    spawn_execution(&state, &id.task_id, &id.execution_id, "test deletion").unwrap();
    let process = state
        .real
        .get(&id.execution_id)
        .expect("process registered");
    crate::deletion::delete(&state, &id.task_id, "user_test").unwrap();
    assert!(process.child.lock().unwrap().try_wait().unwrap().is_some());
    assert!(!state.real.is_alive(&id.execution_id));
    assert!(state.db.get_task(&id.task_id).unwrap().is_none());
    assert!(!state.task_fs.task_dir(&id.task_id).exists());
    assert!(spawn_execution(&state, &id.task_id, &id.execution_id, "late retry").is_err());
    assert!(!state.task_fs.task_dir(&id.task_id).exists());
    let _ = std::fs::remove_dir_all(&state.config.data_dir);
}
