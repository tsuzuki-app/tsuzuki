#!/bin/bash
set -euo pipefail
umask 077
fail(){ printf 'gui-test: %s\n' "$*" >&2; exit 1; }
[ "$(uname -s)" = Darwin ] || fail 'macOS only.'
# Per-user state stays outside the worktree. This is also the fixed path at
# which macOS grants should be made. Never store production settings here.
script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
repo="$(cd -- "$script_dir/../.." && pwd -P)"
[ "$script_dir" = "$repo/tools/demo" ] && [ ! -L "$script_dir/gui-test.sh" ] ||
  fail "Run the real script at tools/demo/gui-test.sh in a Tsuzuki checkout."
[ "$(/usr/bin/git -C "$repo" rev-parse --show-toplevel 2>/dev/null)" = "$repo" ] ||
  fail 'Expected a Tsuzuki Git checkout.'
base="$HOME/projects/tsuzuki-gui-test"
[ ! -L "$base" ] || fail "Not a real directory: $base"
mkdir -p "$base"
[ -O "$base" ] && [ "$(cd -- "$base" && pwd -P)" = "$base" ] ||
  fail "Unexpected test directory: $base"
case "$base/" in "$repo/"*) fail 'Test state must be outside the checkout.';; esac
# Ignore only this launcher so it can be tested while staged locally. Actual
# application sources and every other untracked file must still be clean.
git_dirty(){ /usr/bin/git -C "$repo" status --porcelain --untracked-files=all -- . ':(top,exclude)tools/demo/gui-test.sh'; }
for p in cache runtime; do
  [ ! -L "$base/$p" ] || fail "Unexpected symbolic link: $base/$p"
  mkdir -p "$base/$p"; [ -O "$base/$p" ] || fail "Not owned: $base/$p"
done
app="$base/Tsuzuki-Compatibility-Test.app"
bin="$app/Contents/MacOS/TsuzukiLab"
id=org.tsuzuki.lab.compatibilitytest
prod=/Applications/Tsuzuki.app
prod_bin="$prod/Contents/MacOS/TsuzukiLab"
run="$base/runtime"
testhome="$run/home"
log="$run/state.log"
job="org.tsuzuki.lab.gui-test-mock.$UID"
port=49833
marker="$run/restore-production"
pid_for(){
  /bin/ps -axo pid=,command= | /usr/bin/awk -v p="$1" '{
    n=$1; sub(/^[[:space:]]*[0-9]+[[:space:]]+/,"");
    if ($0==p || index($0,p " ")==1) {print n; exit}
  }'
}
any_tsuzuki(){
  /bin/ps -axo pid=,command= | /usr/bin/awk -v p="$prod_bin" -v t="$bin" '{
    n=$1; sub(/^[[:space:]]*[0-9]+[[:space:]]+/,"");
    if ($0!=p && $0!=t && index($0,p " ")!=1 && index($0,t " ")!=1 &&
      $0 ~ /\/Contents\/MacOS\/TsuzukiLab( |$)/ && substr($0,1,1)=="/") {
      if ($0 ~ /TsuzukiLab$/) {print n; exit}
    }
  }'
}
is_our_job(){
  [ -f "$run/mock-executable" ] && [ ! -L "$run/mock-executable" ] || return 1
  IFS= read -r jpath < "$run/mock-executable" || return 1
  case "$jpath" in "$base"/cache/*/mock-api) ;; *) return 1;; esac
  /bin/launchctl list "$job" 2>/dev/null | /usr/bin/grep -Fq '"Program" = '"\"$jpath\";"
}
job_exists(){ /bin/launchctl list "$job" >/dev/null 2>&1; }
listeners(){ /usr/sbin/lsof -nP -tiTCP:"$port" -sTCP:LISTEN 2>/dev/null || :; }
mock_ready(){
  is_our_job || return 1
  jp="$(/bin/launchctl list "$job" | /usr/bin/awk '$1=="\"PID\"" {gsub(/;/,"",$3);print $3}')"
  [ -n "$jp" ] && [ "$(listeners)" = "$jp" ] &&
    /usr/bin/curl --noproxy '*' -fsS --max-time 1 "http://127.0.0.1:$port/v1/models" >/dev/null 2>&1
}
stop_bin(){
  b="$1"; p="$(pid_for "$b")"; [ -n "$p" ] || return 0
  [ "$(pid_for "$b")" = "$p" ] || return 1
  /bin/kill -TERM "$p" || return 1
  for i in {1..30}; do [ -z "$(pid_for "$b")" ] && return 0; /bin/sleep .1; done
  return 1
}
restore(){
  if [ -f "$marker" ]; then
    [ -z "$(pid_for "$bin")" ] || return 1
    if [ -z "$(pid_for "$prod_bin")" ]; then
      [ -x "$prod_bin" ] && /usr/bin/open "$prod" || return 1
      for i in {1..30}; do [ -n "$(pid_for "$prod_bin")" ] && break; /bin/sleep .1; done
    fi
    [ -n "$(pid_for "$prod_bin")" ] || return 1
    /bin/rm -f "$marker"
  fi
}
cleanup(){
  stop_bin "$bin" || { echo 'Test app did not stop; production remains paused.' >&2; return 1; }
  if job_exists; then
    is_our_job || { restore || :; echo 'Refusing to remove an unverified launchd job.' >&2; return 1; }
    /bin/launchctl remove "$job" || { restore || :; return 1; }
  fi
  /bin/rm -f "$run/mock-executable"
  restore
}
preflight(){
  case "$(/usr/bin/git -C "$repo" remote get-url origin)" in
    https://github.com/tsuzuki-app/tsuzuki.git|https://github.com/tsuzuki-app/tsuzuki|git@github.com:tsuzuki-app/tsuzuki.git|ssh://git@github.com/tsuzuki-app/tsuzuki.git) ;;
    *) fail 'Unexpected origin; expected tsuzuki-app/tsuzuki.';;
  esac
  dirty="$(git_dirty)" || fail 'Cannot read Git status.'
  [ -z "$dirty" ] || fail 'Checkout is dirty (including untracked files); no build or app switch was attempted.'
  commit="$(/usr/bin/git -C "$repo" rev-parse HEAD)"
  [[ "$commit" =~ ^[0-9a-f]{40}$ ]] || fail 'Bad Git commit ID.'
  cache="$base/cache/$commit-demo-v1"
  cached="$cache/Tsuzuki-Compatibility-Test.app"
}
check_app(){
  [ -x "$1/Contents/MacOS/TsuzukiLab" ] &&
    [ "$(/usr/libexec/PlistBuddy -c Print:CFBundleIdentifier "$1/Contents/Info.plist")" = "$id" ] &&
    /usr/bin/codesign --verify --strict -R "=identifier \"$id\"" "$1"
}
cache_valid(){
  [ ! -L "$cache" ] && [ ! -L "$cached" ] && [ ! -L "$cache/mock-api" ] &&
  [ -x "$cache/mock-api" ] && [ -x "$cache/send-tagged-tab" ] &&
  [ -f "$cache/artifacts.sha256" ] && check_app "$cached" &&
  (cd "$cache" && /usr/bin/shasum -a 256 -c artifacts.sha256 >/dev/null)
}
prepare(){
  if [ -d "$cache" ]; then cache_valid || fail "Cache validation failed: $cache"; echo "Reusing tagged build $commit"; return; fi
  [ ! -e "$cache" ] && [ ! -L "$cache" ] || fail 'Cache path is occupied.'
  temp="$(/usr/bin/mktemp -d "$base/cache/.build.XXXXXX")"
  name=Tsuzuki-Compatibility-Test.app
  # Explicitly avoid inheriting a custom stale FFI directory or a different Cargo target.
  (
    cd "$repo"
    unset TSUZUKI_FFI_DIR TSUZUKI_TRACE_SCREEN_PERMISSION TSUZUKI_DEMO_TAB_INPUT CARGO_TARGET_DIR
    export PATH="$HOME/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin:$PATH"
    TSUZUKI_DEMO_INPUT=1 TSUZUKI_CODESIGN_IDENTITY=- /bin/bash platforms/macos/build-prototype.sh "$temp/$name"
    cargo build --locked --release --package mock-api
    /usr/bin/install -m 700 target/release/mock-api "$temp/mock-api"
    /usr/bin/swiftc tools/demo/send-tagged-tab.swift -o "$temp/send-tagged-tab"
  )
  pl="$temp/$name/Contents/Info.plist"
  /usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier $id" "$pl"
  /usr/libexec/PlistBuddy -c 'Set :CFBundleName Tsuzuki Compatibility Test' "$pl"
  /usr/libexec/PlistBuddy -c 'Set :CFBundleDisplayName Tsuzuki Compatibility Test' "$pl"
  /usr/bin/codesign --force --sign - --requirements "=designated => identifier \"$id\"" "$temp/$name"
  check_app "$temp/$name" || fail 'Built test bundle identity could not be verified.'
  [ "$(/usr/bin/git -C "$repo" rev-parse HEAD)" = "$commit" ] &&
    dirty="$(git_dirty)" || fail 'Cannot read Git status.'
  [ -z "$dirty" ] || fail 'Checkout changed during the build; not caching.'
  (cd "$temp" && /usr/bin/shasum -a 256 "$name/Contents/MacOS/TsuzukiLab" mock-api send-tagged-tab > artifacts.sha256)
  /bin/mv "$temp" "$cache"; temp=''
}
mode="${1:-status}"
case "$mode" in
status)
  echo "Test app PID: $(pid_for "$bin" || :)"
  echo "Production app PID: $(pid_for "$prod_bin" || :)"
  if mock_ready; then echo "Mock: ready, 127.0.0.1:$port"; elif is_our_job; then echo 'Mock: managed job not ready'; else echo 'Mock: not managed/running'; fi
  [ ! -f "$marker" ] || echo 'Production restoration pending.'
  [ ! -f "$run/installed-commit" ] || { printf 'Installed test commit: '; /bin/cat "$run/installed-commit"; }
  echo "State log: $log"; exit 0 ;;
start|stop|build) ;;
*) fail 'Usage: tools/demo/gui-test.sh [start|status|stop|build]' ;;
esac
lock="$run/launcher.lock"
/bin/mkdir "$lock" 2>/dev/null || fail "Another invocation is active, or a previous launcher stopped unexpectedly. Inspect $lock before removal."
temp=''
rollback=0
finish(){
  val=$?
  trap - EXIT INT TERM
  if [ "$rollback" = 1 ]; then cleanup || val=1; fi
  if [ -n "$temp" ] && [ -d "$temp" ]; then /bin/rm -rf "$temp"; fi
  /bin/rmdir "$lock" || :
  exit "$val"
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
[ ! -L "$marker" ] && [ ! -L "$app" ] || fail 'Unexpected symbolic link in the runtime.'
if [ "$mode" = stop ]; then cleanup || fail 'Cleanup or production restoration was not completed.'; echo 'Test app stopped; original production state restored.'; exit 0; fi
preflight
if [ "$mode" = build ]; then prepare; exit 0; fi
if [ -n "$(pid_for "$bin")" ]; then
  [ "$(/bin/cat "$run/installed-commit" 2>/dev/null || :)" = "$commit" ] && mock_ready || fail 'A test app is already running for another commit or without the local mock. Run stop first.'
  echo "Already running for $commit (cached)."; exit 0
fi
[ -z "$(any_tsuzuki)" ] || fail 'Another Tsuzuki copy is running from an unexpected location.'
[ ! -f "$marker" ] || fail 'Previous restoration is pending; run stop before starting.'
! job_exists && [ -z "$(listeners)" ] || fail "Port $port or the mock job label is already in use; no process was stopped."
prepare
if [ "$(/bin/cat "$run/installed-commit" 2>/dev/null || :)" != "$commit" ] ||
  ! check_app "$app" || ! /usr/bin/cmp -s "$bin" "$cached/Contents/MacOS/TsuzukiLab"; then
  install_tmp="$(/usr/bin/mktemp -d "$base/.install.XXXXXX")"; temp="$install_tmp"
  /usr/bin/ditto "$cached" "$install_tmp/Tsuzuki-Compatibility-Test.app"
  check_app "$install_tmp/Tsuzuki-Compatibility-Test.app" || fail 'Copied app identity could not be verified.'
  if [ -e "$app" ]; then
    check_app "$app" || fail "An unrelated app exists at $app; not replacing it."
    /bin/mv "$app" "$install_tmp/old.app"
  fi
  /bin/mv "$install_tmp/Tsuzuki-Compatibility-Test.app" "$app"
  printf '%s\n' "$commit" > "$run/installed-commit"
fi
[ ! -L "$testhome" ] && [ ! -L "$log" ] || fail 'Unexpected symbolic link in test HOME or log.'
home_stage="$(/usr/bin/mktemp -d "$run/.home.XXXXXX")"
cfg="$home_stage/Library/Application Support/Tsuzuki"
mkdir -p "$cfg"
cat > "$cfg/config.toml" <<CFG
provider = "openai"
welcomed = true

[openai]
base_url = "http://127.0.0.1:$port/v1"
model = "demo"
CFG
printf '[{"provider":"openai","base_url":"http://127.0.0.1:%s/v1","model":"demo","images":true}]\n' "$port" > "$cfg/image_support.json"
if [ -e "$testhome" ]; then /bin/mv "$testhome" "$home_stage.old"; fi
/bin/mv "$home_stage" "$testhome"
[ ! -d "$home_stage.old" ] || /bin/rm -rf "$home_stage.old"
: > "$log"
rollback=1
if [ -n "$(pid_for "$prod_bin")" ]; then
  : > "$marker"
  stop_bin "$prod_bin" || fail 'Production did not stop normally.'
fi
[ -z "$(any_tsuzuki)" ] || fail 'Another Tsuzuki started during preflight.'
printf '%s\n' "$cache/mock-api" > "$run/mock-executable"
/bin/launchctl submit -l "$job" -- "$cache/mock-api" --port "$port" --reply ' we can meet in the afternoon.' --delay-ms 450
for i in {1..40}; do
  if mock_ready; then break; fi
  /bin/sleep .15
done
mock_ready || fail 'Local mock did not become ready.'
# Explicitly bypass all local-network proxy environment spellings for this run.
/usr/bin/open --env "HOME=$testhome" --env "TSUZUKI_STATE_LOG=$log" \
  --env 'NO_PROXY=127.0.0.1,localhost' --env 'no_proxy=127.0.0.1,localhost' \
  --env 'HTTP_PROXY=' --env 'http_proxy=' --env 'HTTPS_PROXY=' --env 'https_proxy=' \
  --env 'ALL_PROXY=' --env 'all_proxy=' --env 'RUST_LOG=off' "$app"
for i in {1..40}; do [ -n "$(pid_for "$bin")" ] && break; /bin/sleep .2; done
[ -n "$(pid_for "$bin")" ] || fail 'Local test app did not start.'
rollback=0
echo "Running cached tagged test $commit; permission/setup, if requested, must be done by the user."
echo "Local mock: 127.0.0.1:$port; state log: $log"
echo "Tagged helper: $cache/send-tagged-tab"
