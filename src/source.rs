use crate::{cmd, read};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

fn allowed(path: &Path) -> bool {
    path.components().all(|c| {
        let Component::Normal(name) = c else {
            return false;
        };
        let n = name.to_string_lossy().to_ascii_lowercase();
        !n.starts_with(".env")
            && !matches!(
                n.as_str(),
                ".aws"
                    | ".offload"
                    | ".gitleaks.toml"
                    | ".gitleaksignore"
                    | ".ssh"
                    | ".git"
                    | ".netrc"
                    | ".npmrc"
                    | ".pypirc"
                    | ".cargo-credentials"
                    | "credentials"
                    | "credentials.toml"
                    | "settings.xml"
                    | "id_rsa"
                    | "id_ed25519"
                    | "local.properties"
            )
            && ![".pem", ".key", ".pfx", ".p12", ".jks", ".tfvars", ".kdbx"]
                .iter()
                .any(|ext| n.ends_with(ext))
            && !n.contains(".tfstate")
            && !n.ends_with(".tfvars.json")
    })
}

// Copy exactly the reviewed Git paths. Never include ignored files, symlinks or the Git directory.
pub fn pack(includes: &[PathBuf], dir: &Path, list_files: bool) -> Result<()> {
    let root = fs::canonicalize(".")?;
    ensure!(
        read(cmd("git").args(["rev-parse", "--show-prefix"]))?.is_empty(),
        "run from the Git root"
    );
    let list = cmd("git").args(["ls-files", "-z", "--cached"]).output()?;
    ensure!(list.status.success(), "cannot enumerate tracked files");
    let stage = dir.join("source");
    fs::create_dir(&stage)?;
    let mut count = 0;
    let mut bytes = 0;
    let mut found = vec![false; includes.len()];
    for name in std::str::from_utf8(&list.stdout)?.split_terminator('\0') {
        let p = Path::new(name);
        let mut selected = false;
        for (i, prefix) in includes.iter().enumerate() {
            if p.starts_with(prefix) {
                found[i] = true;
                selected = true;
            }
        }
        if !selected {
            continue;
        }
        ensure!(
            allowed(p) && !p.is_symlink() && p.is_file() && p.canonicalize()? == root.join(p),
            "blocked source entry: {name}"
        );
        bytes += fs::metadata(p)?.len();
        ensure!(bytes <= 100 * 1024 * 1024, "source exceeds 100 MiB");
        let dest = stage.join(p);
        fs::create_dir_all(dest.parent().context("missing staging directory")?)?;
        fs::copy(p, &dest)?;
        if list_files {
            println!("{name}");
        }
        count += 1;
    }
    ensure!(
        count > 0 && found.iter().all(|v| *v),
        "each --include must match a tracked file or directory"
    );
    let scan = cmd("gitleaks")
        .current_dir(dir)
        .env_remove("GITLEAKS_CONFIG")
        .env_remove("GITLEAKS_CONFIG_TOML")
        .args(["dir", "source", "--redact", "--no-banner", "--no-color"])
        .output()?;
    ensure!(
        scan.status.success(),
        "secret scan failed or flagged a file; upload blocked"
    );
    read(cmd("tar").current_dir(dir).args([
        "--numeric-owner",
        "-czf",
        "input.tgz",
        "-C",
        "source",
        ".",
    ]))?;
    fs::remove_dir_all(stage)?;
    println!("Selected {count} tracked files ({bytes} bytes), secret scan passed");
    Ok(())
}

#[test]
fn excludes_sensitive_paths() {
    for name in [
        "example.key",
        "a/.env.dev",
        "x/../bad",
        "/outside",
        ".aws/config",
        "k.PEM",
        "a/id_ed25519",
        ".offload/identity/config",
        "src/.gitleaks.toml",
        ".gitleaksignore",
        "example.tfvars.json",
        "state.tfstate.backup",
    ] {
        assert!(!allowed(Path::new(name)));
    }
    assert!(allowed(Path::new("src/keyboard.rs")));
}
