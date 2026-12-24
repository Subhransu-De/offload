set -eu
trap 'sudo -n shutdown -h +1 >/dev/null 2>&1 || true' EXIT
sudo -n useradd -m -s /bin/bash builder
sudo -n -u builder tar -xzf - -C /home/builder --no-same-owner
sudo -n systemctl stop offload-idle.timer
echo 'phase=received'
export DEBIAN_FRONTEND=noninteractive
sudo -n apt-get -o Acquire::Retries=2 update -qq >/dev/null 2>&1
case "$1" in
  cargo)
    sudo -n DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends build-essential pkg-config libssl-dev time >/dev/null 2>&1
    tool='https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu/rustup-init'
    curl -fsS "$tool" -o /tmp/rustup-init
    curl -fsS "$tool.sha256" -o /tmp/check
    (cd /tmp && sha256sum -c check >/dev/null && chmod 755 rustup-init)
    toolchain=stable
    if [ -f /home/builder/rust-toolchain.toml ] || [ -f /home/builder/rust-toolchain ]; then
      toolchain=none
    fi
    sudo -n -H -u builder /tmp/rustup-init -y --no-modify-path --default-toolchain "$toolchain" --profile minimal >/dev/null 2>&1
    ;;
  mvn)
    sudo -n DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends openjdk-17-jdk-headless time >/dev/null 2>&1
    curl -fsS https://repo.maven.apache.org/maven2/org/apache/maven/apache-maven/3.9.11/apache-maven-3.9.11-bin.tar.gz -o /tmp/mvn.tgz
    echo 'bcfe4fe305c962ace56ac7b5fc7a08b87d5abd8b7e89027ab251069faebee516b0ded8961445d6d91ec1985dfe30f8153268843c89aa392733d1a3ec956c9978  /tmp/mvn.tgz' | sha512sum -c - >/dev/null
    sudo -n tar xzf /tmp/mvn.tgz -C /opt
    ;;
  *) exit 64 ;;
esac
cd /home/builder
echo 'phase=build'
code=0
sudo -n -u builder -H env PATH=/home/builder/.cargo/bin:/opt/apache-maven-3.9.11/bin:/usr/bin:/bin /usr/bin/time -f 'wall_s=%e user_s=%U sys_s=%S max_rss_kib=%M' -o /tmp/offload.stats -- "$@" > /tmp/build.log 2>&1 || code=$?
tail -n1 /tmp/offload.stats
grep -Eo 'test result: (ok|FAILED)\. [0-9]+ passed; [0-9]+ failed|Tests run: [0-9]+, Failures: [0-9]+, Errors: [0-9]+, Skipped: [0-9]+' /tmp/build.log | uniq | tail -n 3 || true
if [ "$code" -ne 0 ]; then
  grep -Eo 'error\[E[0-9]+\]|error: [a-z ]{3,55}|BUILD FAILURE|Rule [0-9]+: [a-zA-Z0-9.]+ failed|[0-9]+ errors reported by Checkstyle|[a-zA-Z0-9_]+\.java:\[[0-9,]+\] [a-zA-Z ]+|Could not resolve dependencies|COMPILATION ERROR|Non-resolvable parent POM|Failed to execute goal [a-zA-Z0-9.:-]+|HTTP [0-9]{3}' /tmp/build.log | head -n 6 || true
fi
echo "exit=$code"
exit "$code"
