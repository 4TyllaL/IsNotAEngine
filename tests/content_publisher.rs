use content_hub::store::Stage;
use std::path::Path;
use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_content-publisher"))
        .args(args)
        .output()
        .unwrap()
}

fn success(args: &[&str]) {
    let result = run(args);
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn publisher_packages_both_demos_and_validates_the_signed_bundle() {
    let stage = Stage::new(&std::env::temp_dir()).unwrap();
    let wallpapers =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/content-repository-template/wallpapers");
    let release = stage.path().join("release");
    let private = stage.path().join("test-key.pk8");
    let public = stage.path().join("test-key.hex");
    let catalog = release.join("catalog/catalog.json");
    let signature = release.join("catalog/catalog.sig");
    let path = |path: &Path| path.to_str().unwrap().to_owned();
    let release = path(&release);
    let public = path(&public);
    let private = path(&private);
    let catalog = path(&catalog);
    let signature = path(&signature);
    let scaffolds = path(&stage.path().join("drafts"));
    success(&["new", &scaffolds, "original-test", "shader"]);
    assert!(
        !run(&["new", &scaffolds, "../unsafe", "shader"])
            .status
            .success()
    );
    success(&[
        "build-catalog",
        &path(&wallpapers),
        &release,
        "9",
        "fixture-9",
    ]);
    success(&["keygen", &private, &public]);
    assert!(!run(&["keygen", &private, &public]).status.success());
    success(&["sign-catalog", &private, &catalog, &signature]);
    success(&["verify-catalog", &public, &catalog, &signature]);
    success(&["verify-release", &public, &release]);

    let bytes = std::fs::read(&catalog).unwrap();
    let parsed = content_hub::Catalog::parse(&bytes).unwrap();
    assert_eq!(parsed.catalog_version, 9);
    assert_eq!(parsed.wallpapers.len(), 2);
    std::fs::write(&catalog, [bytes.as_slice(), b" "].concat()).unwrap();
    assert!(!run(&["verify-release", &public, &release]).status.success());
}
