#[test]
fn python_unittest_covers_request_shape_and_errors() {
    let status = std::process::Command::new("python3")
        .args(["-m", "unittest", "tests/python/test_praxis.py"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .status()
        .expect("python3");
    assert!(status.success());
}
