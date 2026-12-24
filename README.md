# Offload

Run a CPU- or memory-heavy command on a temporary cloud worker and keep your computer free. Offload uploads only the files you select, reports the result and resource usage, then removes the worker and its disk. Build artifacts and full logs stay on the worker.

## Run a job

From the root of a Git checkout, choose the paths your command needs. Replace `<command>` with a supported command and its arguments. Use `offload run --help` to check which commands the worker supports.

```text
offload run --dry-run --project demo --include src --include tests --size small --minutes 15 -- <command>
```

Check the file list and contents for private data. Remove `--dry-run` to start a paid job. Each run needs a configured Offload identity and uses a fresh Spot worker that can be interrupted.

| Option | What it does |
| --- | --- |
| `--project <name>` | Labels the job's cloud resources. Use a nonpersonal name. |
| `--include <path>` | Selects a tracked file or directory. Repeat for each path the command needs. Local edits are included. Untracked files are skipped. The total limit is 100 MiB. |
| `--dry-run` | Lists and scans the selection locally without uploading files or starting a worker. |
| `--size <size>` | Selects the CPU and memory shown below. Defaults to `medium`. |
| `--minutes <n>` | Sets the expiry deadline, including provisioning and setup. Defaults to 15 minutes. Accepts 5–60. |
| `--region <region>` | Selects a region allowed by the configured identity. |
| `--` | Separates Offload options from the command to run remotely. |

| Size | vCPUs | Memory |
| --- | ---: | ---: |
| `small` | 4 | 16 GiB |
| `medium` | 8 | 32 GiB |
| `large` | 16 | 64 GiB |
| `xl` | 32 | 128 GiB |

## Check and clean up

- `offload status` checks jobs recorded on this computer and shows their instance state, disk count, and deadline.
- `offload cleanup <job-id>` retries cleanup using the saved job state. Run it after the original process has exited. Use the job ID printed by `run` or `status`.
- `offload help` lists commands. Add `--help` to any command to see its options.
- `offload --version` prints the installed version.

If your computer disconnects, the cloud service still requests termination at the deadline. Deletion can take longer. Keep the local job state until cleanup finishes.
