#!/usr/bin/env bash
# Builds the release programs of highwater on a Linux or macOS machine.
# Works with bash 3.2, the version that macOS ships.
set -euo pipefail

usage() {
    cat <<'EOF'
Builds the release programs of highwater for Linux, Windows and macOS.

Usage: bash scripts/build.sh [--allow-dirty] [TARGET]...

Targets, all of them by default:
  x86_64-unknown-linux-gnu   Linux x64
  x86_64-pc-windows-gnu      Windows x64 (build.ps1 makes x86_64-pc-windows-msvc instead)
  aarch64-apple-darwin       macOS Apple silicon
  x86_64-apple-darwin        macOS Intel

Options:
  --allow-dirty   Build even if the working tree has uncommitted changes
  -h, --help      Show this help

Writes one program per target and a SHA256SUMS file to dist/v<version>.
Programs for other systems are cross-compiled with zig.
Nothing is uploaded, tagged or committed.
EOF
}

if [ -t 1 ]; then
    bold=$'\e[1m' dim=$'\e[2m' red=$'\e[31m' green=$'\e[32m' yellow=$'\e[33m'
    blue=$'\e[34m' cyan=$'\e[36m' bright_blue=$'\e[94m' reset=$'\e[0m'
else
    bold='' dim='' red='' green='' yellow='' blue='' cyan='' bright_blue='' reset=''
fi

step() { printf '\n%s▶ %s%s\n' "$cyan$bold" "$1" "$reset"; }
ok() { printf '  %s✔ %s%s\n' "$green" "$1" "$reset"; }
note() { printf '  %s⚠ %s%s\n' "$yellow" "$1" "$reset"; }
die() {
    printf '\n  %s✘ %s%s\n\n' "$red" "$1" "$reset" >&2
    exit 1
}

banner() {
    printf '\n  %s━━━━━━━━━━━━━━━━%s\n' "$yellow" "$reset"
    printf '  %s▁▂▃▅%s▆▇█▇%s▅▄▅▆%s▇▅▃▁%s   %shighwater %s%s\n' \
        "$blue" "$bright_blue" "$cyan" "$bright_blue" "$reset" "$bold" "$1" "$reset"
    printf '  %s%s%s\n' "$dim" "$2" "$reset"
}

system_name() {
    case $1 in
        x86_64-unknown-linux-gnu) echo 'Linux x64' ;;
        x86_64-pc-windows-gnu) echo 'Windows x64' ;;
        aarch64-apple-darwin) echo 'macOS Apple silicon' ;;
        x86_64-apple-darwin) echo 'macOS Intel' ;;
        *) return 1 ;;
    esac
}

platform() {
    case $1 in
        x86_64-unknown-linux-gnu) echo linux_x64 ;;
        x86_64-pc-windows-gnu) echo windows_x64 ;;
        aarch64-apple-darwin) echo macos_arm64 ;;
        x86_64-apple-darwin) echo macos_x64 ;;
        *) return 1 ;;
    esac
}

# Apple's own linker is used on a Mac. Linux always goes through zig, which can target an old glibc.
needs_zig() {
    case $1 in
        *-apple-darwin) [ "$(uname -s)" != Darwin ] ;;
        *) true ;;
    esac
}

sha256() {
    if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi
}

# The oldest glibc that Rust supports, so that the program starts on old distributions too.
glibc=2.17
allow_dirty=false
targets=()
while [ $# -gt 0 ]; do
    case $1 in
        --allow-dirty) allow_dirty=true ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            system_name "$1" >/dev/null || die "unknown option or target '$1'. See --help"
            targets+=("$1")
            ;;
    esac
    shift
done
if [ ${#targets[@]} -eq 0 ]; then
    targets=(x86_64-unknown-linux-gnu x86_64-pc-windows-gnu aarch64-apple-darwin x86_64-apple-darwin)
fi

case $(uname -s) in
    Linux | Darwin) ;;
    *) die 'this script is for Linux and macOS; run scripts/build.ps1 on Windows' ;;
esac

missing=''
need() { command -v "$1" >/dev/null || missing="$missing"$'\n'"      $1  ->  $2"; }
need cargo https://rustup.rs
need rustup https://rustup.rs
need git https://git-scm.com
for target in "${targets[@]}"; do
    if needs_zig "$target"; then
        need zig https://ziglang.org/download/
        need cargo-zigbuild 'cargo install --locked cargo-zigbuild'
        break
    fi
done
[ -z "$missing" ] || die "missing tools:$missing"

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
package=$(cargo pkgid --package highwater)
version=v${package##*[@#]}
commit=$(git rev-parse HEAD)
host=$(rustc -vV | sed -n 's/^host: //p')
banner "$version" "commit ${commit:0:7} · $(rustc --version)"

changes=$(git status --porcelain)
if [ -n "$changes" ]; then
    [ "$allow_dirty" = true ] ||
        die 'the working tree has uncommitted changes. Commit them, or use --allow-dirty for a trial build'
    echo
    note 'Trial build: the working tree has uncommitted changes. Do not publish the result.'
fi

target_dir=$root/target
dist=$root/dist/$version
mkdir -p "$dist"
# Leftovers of an earlier build must not end up in this release.
rm -f "$dist"/highwater_*_{linux,windows,macos}_{x64,arm64}{,.exe} "$dist/SHA256SUMS"

# Panic messages contain source paths, and those contain the user name on most machines.
metadata=$(cargo metadata --format-version 1 --locked)
crates=$(grep -o '"manifest_path":"[^"]*/registry/src/[^/"]*' <<<"$metadata" | cut -d '"' -f 4 | sort -u)
path_flags="'--remap-path-prefix=$(rustc --print sysroot)=rust', '--remap-path-prefix=$root=highwater'"
while IFS= read -r folder; do
    path_flags="$path_flags, '--remap-path-prefix=$folder=crates'"
done <<<"$crates"

installed=$(rustup target list --installed)
for target in "${targets[@]}"; do
    if ! grep -qx "$target" <<<"$installed"; then
        step "Install the Rust target $target"
        rustup target add "$target"
    fi
done

rows=''
files=()
not_run=false
number=0
for target in "${targets[@]}"; do
    number=$((number + 1))
    step "[$number/${#targets[@]}] $(system_name "$target")  $target"
    started=$SECONDS
    build_target=$target
    case $target in *-linux-gnu) build_target=$target.$glibc ;; esac
    if needs_zig "$target"; then build=zigbuild; else build=build; fi
    cargo "$build" --release --locked --package highwater --target-dir "$target_dir" --target "$build_target" \
        --config "target.$target.rustflags = [$path_flags]"

    extension=''
    case $target in *-windows-*) extension=.exe ;; esac
    program=$target_dir/$target/release/highwater$extension
    if grep -qaF "/$(id -un)/" "$program"; then
        die "$program contains a path with your user name"
    fi
    check='not run'
    if [ "$target" = "$host" ]; then
        reported=$("$program" --version)
        [ "$reported" = "highwater ${version#v}" ] || die "unexpected version: $reported"
        check=starts
    else
        not_run=true
    fi

    file=highwater_${version#v}_$(platform "$target")$extension
    install -m 755 "$program" "$dist/$file"
    files+=("$file")
    ok "$file"

    hash=$(cd "$dist" && sha256 "$file")
    size=$(wc -c <"$dist/$file")
    rows="$rows$(system_name "$target")|$size|$((SECONDS - started))|$check|${hash%% *}"$'\n'
done
# As an assignment, because bash 3.2 ignores a failed subshell.
sums=$(cd "$dist" && sha256 "${files[@]}")
printf '%s\n' "$sums" >"$dist/SHA256SUMS"

step 'Summary'
printf '  %s%-20s %9s  %6s  %-7s  %s%s\n' "$dim" System Size Time Check SHA-256 "$reset"
while IFS='|' read -r system size seconds check hash; do
    [ -n "$system" ] || continue
    if [ "$check" = starts ]; then color=$green; else color=$yellow; fi
    printf '  %s%-20s%s %5s MiB  %6s  %s%-7s%s  %s%s%s\n' "$bold" "$system" "$reset" \
        "$(awk -v b="$size" 'BEGIN { printf "%.1f", b / 1048576 }')" \
        "$(printf '%d:%02d' $((seconds / 60)) $((seconds % 60)))" \
        "$color" "$check" "$reset" "$cyan" "$hash" "$reset"
done <<<"$rows"
if [ "$not_run" = true ]; then
    echo
    note 'Programs marked "not run" were built here but never started. Try them on their own system.'
fi
printf '\n  %sFiles: %s%s\n' "$bold" "$dist" "$reset"
if [ -z "$changes" ]; then
    printf '\n  %sCreate a draft release on GitHub:%s\n' "$bold" "$reset"
    printf "  %sgh release create %s '%s'/* --draft --target %s --title 'highwater %s' --notes-file <notes.md>%s\n\n" \
        "$cyan" "$version" "$dist" "$commit" "$version" "$reset"
fi
