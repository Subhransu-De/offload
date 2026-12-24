use anyhow::{Context, Result, bail, ensure};
use chrono::{SecondsFormat, Utc};
use clap::{Parser, Subcommand, ValueEnum};
use std::{
    fs,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    process::Command,
    thread::sleep,
    time::{Duration, Instant},
};
mod source;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Size {
    /// 4 vCPUs, 16 GiB RAM.
    Small,
    /// 8 vCPUs, 32 GiB RAM.
    Medium,
    /// 16 vCPUs, 64 GiB RAM.
    Large,
    /// 32 vCPUs, 128 GiB RAM.
    Xl,
}

impl Size {
    fn instance_type(self) -> &'static str {
        match self {
            Self::Small => "m6a.xlarge",
            Self::Medium => "m6a.2xlarge",
            Self::Large => "m6a.4xlarge",
            Self::Xl => "m6a.8xlarge",
        }
    }
}

#[derive(Parser)]
#[command(
    version,
    about = "Run a command on a temporary Spot worker and report the result"
)]
struct Cli {
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// List local jobs and check whether their tagged instances and disks still exist.
    Status,
    /// Upload selected tracked files, execute Cargo or Maven, then destroy the worker.
    Run {
        /// Project label used for AWS tags.
        #[arg(long)]
        project: String,
        /// Tracked path relative to the Git root. Repeat for each file or directory.
        #[arg(long, required = true)]
        include: Vec<PathBuf>,
        #[arg(long, default_value = "ap-south-1")]
        region: String,
        /// Worker CPU and memory.
        #[arg(long, value_enum, default_value = "medium")]
        size: Size,
        /// AWS fleet expiry in minutes from submission, including provisioning.
        #[arg(long, default_value_t = 15, value_parser = clap::value_parser!(i64).range(5..=60))]
        minutes: i64,
        /// Print and scan the file selection without contacting AWS.
        #[arg(long)]
        dry_run: bool,
        #[arg(last = true, required = true, value_parser = remote_arg)]
        command: Vec<String>,
    },
    /// Retry teardown using the local Terraform state.
    Cleanup { job: String },
}

fn remote_arg(arg: &str) -> Result<String, String> {
    if arg == "--dry-run" {
        return Err(
            "put --dry-run before the -- separator to avoid launching a paid worker".into(),
        );
    }
    Ok(arg.to_owned())
}
fn cmd(name: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new(name);
        c.creation_flags(0x0800_0000);
        c
    }
    #[cfg(not(windows))]
    Command::new(name)
}
fn read(c: &mut Command) -> Result<String> {
    let name = c.get_program().to_string_lossy().into_owned();
    let r = c.output().with_context(|| format!("starting {name}"))?;
    ensure!(
        r.status.success(),
        "{name} failed: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    Ok(String::from_utf8(r.stdout)?.trim().to_owned())
}
fn home() -> Result<PathBuf> {
    Ok(std::env::home_dir()
        .context("missing home directory")?
        .join(".offload"))
}

// Both clients must use the dedicated key, even in a shell with an active login.
fn cloud_cmd(name: &str) -> Result<Command> {
    dedicated_command(name, &home()?.join("identity"))
}

fn dedicated_command(name: &str, identity: &Path) -> Result<Command> {
    let credentials = identity.join("credentials");
    ensure!(credentials.is_file(), "missing offload credentials");
    let mut c = cmd(name);
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("AWS_")
        {
            c.env_remove(key);
        }
    }
    c.env("AWS_PROFILE", "offload")
        .env("AWS_SHARED_CREDENTIALS_FILE", credentials)
        .env("AWS_CONFIG_FILE", identity.join("config"))
        .env("AWS_EC2_METADATA_DISABLED", "true");
    Ok(c)
}

fn aws(region: &str, args: &[&str]) -> Result<String> {
    read(
        cloud_cmd("aws")?
            .args([
                "--region",
                region,
                "--no-cli-pager",
                "--output",
                "text",
                "--cli-connect-timeout",
                "8",
                "--cli-read-timeout",
                "15",
            ])
            .args(args),
    )
}
fn verify_identity(region: &str) -> Result<()> {
    let arn = aws(region, &["sts", "get-caller-identity", "--query", "Arn"])?;
    ensure!(
        arn.ends_with(":user/offload"),
        "expected the dedicated offload IAM user"
    );
    Ok(())
}

fn tf(dir: &Path, action: &str) -> Result<()> {
    let cache = dir.parent().context("missing job parent")?.join("cache");
    fs::create_dir_all(&cache)?;
    let mut c = cloud_cmd("terraform")?;
    c.current_dir(dir)
        .env("TF_PLUGIN_CACHE_DIR", cache)
        .env_remove("TF_DATA_DIR")
        .env_remove("TF_WORKSPACE")
        .args([action, "-no-color", "-input=false"]);
    if action == "init" {
        c.arg("-lockfile=readonly");
    } else {
        c.arg("-auto-approve");
    }
    eprintln!("Terraform {action} …");
    read(&mut c)?;
    Ok(())
}
fn cleanup(dir: &Path) -> Result<()> {
    ensure!(
        dir.join("main.tf").exists() && dir.join("job.auto.tfvars.json").exists(),
        "missing job state"
    );
    eprintln!("Waiting for AWS deletion confirmation. This can take several minutes.");
    tf(dir, "destroy")?;
    fs::remove_dir_all(dir)?;
    Ok(())
}
fn status(home: &Path) -> Result<()> {
    let mut jobs = 0;
    for entry in fs::read_dir(home)? {
        let path = entry?.path();
        let job = path
            .file_name()
            .context("missing job name")?
            .to_string_lossy();
        if !job.starts_with("job-") || !label(&job) {
            continue;
        }
        let vars = path.join("job.auto.tfvars.json");
        if !vars.is_file() {
            continue;
        }
        let config: serde_json::Value = serde_json::from_slice(&fs::read(vars)?)?;
        let region = config["region"].as_str().context("missing region")?;
        verify_identity(region)?;
        let filter = format!("Name=tag:OffloadJob,Values={job}");
        let states = aws(
            region,
            &[
                "ec2",
                "describe-instances",
                "--filters",
                &filter,
                "--query",
                "Reservations[].Instances[].State.Name",
            ],
        )?;
        let disks = aws(
            region,
            &[
                "ec2",
                "describe-volumes",
                "--filters",
                &filter,
                "--query",
                "length(Volumes)",
            ],
        )?;
        println!(
            "{job} project={} region={region} type={} instance={} volumes={disks} deadline={}",
            config["project"],
            config["instance_type"]
                .as_str()
                .unwrap_or(Size::Medium.instance_type()),
            if states.is_empty() { "none" } else { &states },
            config["deadline"]
        );
        jobs += 1;
    }
    if jobs == 0 {
        println!("No local jobs with pending Terraform state.");
    }
    Ok(())
}
fn label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn host_key(console: &str) -> Option<&str> {
    console.lines().find_map(|line| {
        line.split_once("OFFLOAD_HOST ")
            .map(|(_, k)| k.trim())
            .filter(|k| {
                k.len() == 68
                    && k.starts_with("AAAAC3NzaC1lZDI1NTE5")
                    && k.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
            })
    })
}
fn execute(dir: &Path, region: &str, job: &str, command: &[String], archive: &Path) -> Result<()> {
    let start = Instant::now();
    tf(dir, "apply")?;
    eprintln!("Waiting for Spot and verified host key …");
    let wait = Instant::now();
    let mut instance = None;
    let (ip, key) = loop {
        ensure!(wait.elapsed().as_secs() < 240, "Spot or boot timeout");
        if instance.is_none() {
            let line = aws(
                region,
                &[
                    "ec2",
                    "describe-instances",
                    "--filters",
                    &format!("Name=tag:OffloadJob,Values={job}"),
                    "Name=instance-state-name,Values=running",
                    "--query",
                    "Reservations[].Instances[].[InstanceId,PublicIpAddress]",
                ],
            )?;
            let mut parts = line.split_whitespace();
            if let (Some(id), Some(addr)) = (parts.next(), parts.next())
                && let Ok(ip) = addr.parse::<Ipv4Addr>()
            {
                eprintln!("Running after {:.1}s", start.elapsed().as_secs_f64());
                instance = Some((id.to_owned(), ip));
            }
        }
        if let Some((id, ip)) = &instance {
            let output = aws(
                region,
                &[
                    "ec2",
                    "get-console-output",
                    "--latest",
                    "--instance-id",
                    id,
                    "--query",
                    "Output",
                ],
            )?;
            if let Some(key) = host_key(&output) {
                break (*ip, key.to_owned());
            }
        }
        sleep(Duration::from_secs(4));
    };
    fs::write(dir.join("hosts"), format!("{ip} ssh-ed25519 {key}\n"))?;
    let args = command
        .iter()
        .map(|s| quote(s))
        .collect::<Vec<_>>()
        .join(" ");
    let script = include_str!("worker.sh").replace("\r\n", "\n");
    let remote = format!("bash -c {} offload {args}", quote(&script));
    eprintln!("Worker ready after {:.1}s", start.elapsed().as_secs_f64());
    let status = cmd("ssh")
        .current_dir(dir)
        .args([
            "-F",
            "none",
            "-T",
            "-i",
            "key",
            "-oBatchMode=yes",
            "-oIdentitiesOnly=yes",
            "-oStrictHostKeyChecking=yes",
            "-oUserKnownHostsFile=hosts",
            "-oGlobalKnownHostsFile=none",
            "-oHostKeyAlgorithms=ssh-ed25519",
            "-oConnectTimeout=15",
            "-oServerAliveInterval=10",
            "-oServerAliveCountMax=3",
        ])
        .arg(format!("ubuntu@{ip}"))
        .arg(remote)
        .stdin(fs::File::open(archive)?)
        .status()?;
    println!(
        "Elapsed before cleanup: {:.1}s",
        start.elapsed().as_secs_f64()
    );
    ensure!(status.success(), "remote command failed ({status})");
    Ok(())
}

fn main() -> Result<()> {
    let home = home()?;
    fs::create_dir_all(&home)?;
    let (project, include, region, size, minutes, dry_run, command) = match Cli::parse().action {
        Action::Status => return status(&home),
        Action::Cleanup { job } => {
            ensure!(label(&job) && job.starts_with("job-"), "invalid job ID");
            let dir = home.join(job);
            let config: serde_json::Value =
                serde_json::from_slice(&fs::read(dir.join("job.auto.tfvars.json"))?)?;
            verify_identity(config["region"].as_str().context("missing region")?)?;
            return cleanup(&dir);
        }
        Action::Run {
            project,
            include,
            region,
            size,
            minutes,
            dry_run,
            command,
        } => (project, include, region, size, minutes, dry_run, command),
    };
    ensure!(
        label(&project) && label(&region),
        "invalid project or region"
    );
    ensure!(
        matches!(command[0].as_str(), "cargo" | "mvn"),
        "supported tools: cargo, mvn"
    );
    let instance_type = size.instance_type();
    println!(
        "Worker: {size:?} ({instance_type}), region {region}, deadline in {minutes} minutes from submission"
    );
    let input = tempfile::tempdir_in(&home)?;
    source::pack(&include, input.path(), dry_run)?;
    if dry_run {
        return Ok(());
    }
    verify_identity(&region)?;
    let ip =
        read(cmd("curl").args(["-4fsS", "--max-time", "10", "https://checkip.amazonaws.com"]))?
            .parse::<Ipv4Addr>()?;
    let work = tempfile::Builder::new()
        .prefix("job-")
        .rand_bytes(14)
        .tempdir_in(&home)?;
    let dir = work.path();
    let job = dir
        .file_name()
        .context("missing job name")?
        .to_string_lossy()
        .to_string();
    eprintln!("Job {job}");
    fs::write(
        dir.join("main.tf"),
        include_str!("../infra/main.tf").replace("\r\n", "\n"),
    )?;
    fs::write(
        dir.join(".terraform.lock.hcl"),
        include_str!("../infra/.terraform.lock.hcl"),
    )?;
    read(cmd("ssh-keygen").current_dir(dir).args([
        "-q", "-t", "ed25519", "-C", "offload", "-N", "", "-f", "key",
    ]))?;
    let pk = fs::read_to_string(dir.join("key.pub"))?;
    tf(dir, "init")?;
    let deadline = (Utc::now() + chrono::Duration::minutes(minutes))
        .to_rfc3339_opts(SecondsFormat::Secs, true);
    let vars = serde_json::json!({
        "project": project, "job": job, "region": region, "instance_type": instance_type,
        "deadline": deadline, "source_ip": ip.to_string(), "public_key": pk.trim()
    });
    fs::write(dir.join("job.auto.tfvars.json"), serde_json::to_vec(&vars)?)?;
    // Keep the archive in the recoverable job directory if the controller dies.
    let archive = dir.join("input.tgz");
    fs::rename(input.path().join("input.tgz"), &archive)?;
    drop(input);
    let dir = work.keep();
    eprintln!("Fleet expires at {deadline}");
    let result = execute(&dir, &region, &job, &command, &archive);
    if let Err(error) = &result {
        eprintln!("Job failed before cleanup: {error}");
    }
    if let Err(e) = cleanup(&dir) {
        bail!("job result: {result:?}; cleanup failed: {e}; retry offload cleanup {job}");
    }
    println!("Terraform cleanup complete");
    result
}
#[test]
fn worker_sizes_are_bounded_and_default_to_medium() {
    let args = ["offload", "run", "--project", "demo", "--include", "src"];
    let parse = |flags: &[&str]| {
        Cli::try_parse_from(
            args.into_iter()
                .chain(flags.iter().copied())
                .chain(["--", "cargo", "test"]),
        )
    };
    for (flags, expected) in [
        (&[][..], "m6a.2xlarge"),
        (&["--size", "small"], "m6a.xlarge"),
        (&["--size", "medium"], "m6a.2xlarge"),
        (&["--size", "large"], "m6a.4xlarge"),
        (&["--size", "xl"], "m6a.8xlarge"),
    ] {
        let Action::Run { size, .. } = parse(flags).unwrap().action else {
            panic!("expected run")
        };
        assert_eq!(size.instance_type(), expected);
    }
    assert!(parse(&["--size", "m6a.16xlarge"]).is_err());
}
#[test]
fn clients_require_an_isolated_profile() {
    let dir = tempfile::tempdir().unwrap();
    let credentials = dir.path().join("credentials");
    assert!(dedicated_command("aws", dir.path()).is_err());
    fs::write(&credentials, "[offload]").unwrap();
    for name in ["aws", "terraform"] {
        let command = dedicated_command(name, dir.path()).unwrap();
        let settings: std::collections::HashMap<_, _> = command.get_envs().collect();
        let setting = |key: &str| settings[std::ffi::OsStr::new(key)].unwrap();
        assert_eq!(setting("AWS_PROFILE"), "offload");
        assert_eq!(
            setting("AWS_SHARED_CREDENTIALS_FILE"),
            credentials.as_os_str()
        );
        assert_eq!(setting("AWS_EC2_METADATA_DISABLED"), "true");
    }
}
#[test]
fn misplaced_dry_run_cannot_launch() {
    let args = ["offload", "run", "--project", "demo", "--include", "src"];
    assert!(
        Cli::try_parse_from(args.into_iter().chain(["--", "cargo", "run", "--dry-run"])).is_err()
    );
    assert!(
        Cli::try_parse_from(args.into_iter().chain(["--dry-run", "--", "cargo", "run"])).is_ok()
    );
}
#[test]
fn shell_args_are_literal() {
    assert_eq!(quote("a'b $x"), "'a'\\''b $x'");
}
#[test]
fn reject_invalid_labels() {
    assert!(!label("../bad"));
    assert!(!label(""));
    assert!(label("spring-ai"));
}
#[test]
fn reject_spoofed_key() {
    assert!(host_key("OFFLOAD_HOST malformed").is_none());
}
#[test]
fn parse_boot_key_from_console() {
    let key = format!("AAAAC3NzaC1lZDI1NTE5{}", "A".repeat(48));
    let boot = format!("booting\n[ 10.0] cloud-init: OFFLOAD_HOST {key}\r\nready");
    assert_eq!(host_key(&boot), Some(key.as_str()));
}
#[test]
fn require_bounded_expiry_and_explicit_source() {
    let args = ["offload", "run", "--project", "demo"];
    for minutes in ["0", "4", "61"] {
        assert!(
            Cli::try_parse_from(args.into_iter().chain([
                "--include",
                "src",
                "--minutes",
                minutes,
                "--",
                "cargo",
                "test"
            ]))
            .is_err()
        );
    }
    assert!(Cli::try_parse_from(args.into_iter().chain(["--", "cargo", "test"])).is_err());
    assert!(
        Cli::try_parse_from(args.into_iter().chain([
            "--include",
            "src",
            "--",
            "cargo",
            "test",
            "--locked"
        ]))
        .is_ok()
    );
}
