#!/usr/bin/env bash
# Install the release-matched Rust executable when needed, then replace this
# process with it. Keep this bootstrap compatible with macOS Bash 3.2.
set -eEuo pipefail

readonly RELEASE_REPO="zhupanov/larch"
readonly RELEASE_WORKFLOW="zhupanov/larch/.github/workflows/rust-release-assets.yaml"
# The branch .claude-plugin/marketplace.json pins installed plugin content to.
# Shared with RELEASE_PIN_REF in crates/larch-cli/src/release_publish.rs and the
# descriptor's "ref" field; all three change together. Not "release": Git refs
# are paths, so refs/heads/release cannot coexist with the release/v<version>
# candidate branches /release Step 5 creates.
readonly RELEASE_PIN_REF="stable"
readonly LOCK_WAIT_SECONDS=120
readonly LARCH_NO_INSTALL_EXIT=97

plugin_root=""
plugin_data=""
bin_dir=""
binary_path=""
stage_dir=""
stage_parent=""
lock_dir=""
lock_held=false
sha_command=""
# What `check_run_pins` reads and finds of an `implement-epic` command.
epic_run="" epic_loop="" epic_scratch="" epic_epic="" epic_continuation="" epic_limit=""
held_dir="" held_loop="" held_how="" kept_root=""

retry_hint() {
    printf '%s\n' "Retry the command after correcting the reported problem. No existing larch binary was changed before verified installation." >&2
}

die() {
    printf 'larch bootstrap: %s\n' "$1" >&2
    retry_hint
    exit 1
}

read_lock_owner() {
    local owner_path="$1"
    local owner=""
    [ -f "$owner_path" ] && [ ! -L "$owner_path" ] || return 1
    owner="$(awk 'NR == 1 && $0 ~ /^[1-9][0-9]*$/ { value = $0; next } { exit 1 } END { if (NR == 1) print value; else exit 1 }' "$owner_path")" || return 1
    printf '%s\n' "$owner"
}

cleanup() {
    local owner=""
    if [ "$lock_held" = true ] && [ -n "$lock_dir" ] && [ -d "$lock_dir" ] && [ ! -L "$lock_dir" ]; then
        owner="$(read_lock_owner "$lock_dir/owner" 2>/dev/null || true)"
        if [ "$owner" = "$$" ]; then
            rm -f -- "$lock_dir/owner"
            rmdir "$lock_dir" 2>/dev/null || true
        fi
    fi
    lock_held=false
    if [ -n "$stage_dir" ] && [ -n "$stage_parent" ]; then
        case "$stage_dir" in
            "$stage_parent"/.larch-bootstrap.*)
                if [ -d "$stage_dir" ] && [ ! -L "$stage_dir" ]; then
                    rm -rf -- "$stage_dir"
                fi
                ;;
        esac
    fi
    stage_dir=""
}

unexpected_error() {
    local status="$1"
    local line="$2"
    trap - ERR
    printf 'larch bootstrap: installation failed at script line %s (exit %s).\n' "$line" "$status" >&2
    retry_hint
    exit "$status"
}

trap cleanup EXIT
trap 'unexpected_error "$?" "$LINENO"' ERR

validate_absolute_path() {
    local label="$1"
    local path="$2"
    local probe=""
    case "$path" in
        /*) ;;
        *) die "$label must be an absolute path" ;;
    esac
    case "$path/" in
        *$'\n'*|*'/../'*|*'/./'*|*'//'*) die "$label contains an unsafe path component" ;;
    esac
    probe="$path"
    while [ "$probe" != "/" ]; do
        if [ -L "$probe" ]; then
            die "$label or one of its existing ancestors is a symlink: $probe"
        fi
        probe="${probe%/*}"
        [ -n "$probe" ] || probe="/"
    done
}

read_plugin_version() {
    local manifest="$1"
    local version=""
    [ -f "$manifest" ] && [ ! -L "$manifest" ] || die "plugin manifest is missing or unsafe: $manifest"
    version="$(awk -F '"' '$2 == "version" { count++; value = $4 } END { if (count == 1) print value; else exit 1 }' "$manifest")" || die "plugin manifest must contain exactly one version string"
    if ! [[ "$version" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
        die "plugin manifest version is not a release semantic version"
    fi
    printf '%s\n' "$version"
}

validate_release_version() {
    local version="$1"
    if ! [[ "$version" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
        die "requested release version is not a semantic version"
    fi
}

resolve_target() {
    local os_name=""
    local architecture=""
    os_name="$(uname -s)"
    architecture="$(uname -m)"
    case "$os_name:$architecture" in
        Darwin:arm64|Darwin:aarch64) printf '%s\n' "aarch64-apple-darwin" ;;
        Darwin:x86_64|Darwin:amd64) printf '%s\n' "x86_64-apple-darwin" ;;
        Linux:arm64|Linux:aarch64) printf '%s\n' "aarch64-unknown-linux-gnu" ;;
        Linux:x86_64|Linux:amd64) printf '%s\n' "x86_64-unknown-linux-gnu" ;;
        *) die "unsupported operating system or architecture: $os_name/$architecture" ;;
    esac
}

require_release_install_target() {
    local target="$1"
    case "$target" in
        aarch64-apple-darwin) ;;
        *) die "unsupported operating system or architecture for release install: $target (larch releases ship only aarch64-apple-darwin)" ;;
    esac
}

binary_matches_version() {
    local candidate="$1"
    local expected_version="$2"
    local reported=""
    [ -f "$candidate" ] && [ ! -L "$candidate" ] && [ -x "$candidate" ] || return 1
    reported="$("$candidate" --version 2>/dev/null)" || return 1
    [ "$reported" = "larch $expected_version" ]
}

binary_passes_self_check() {
    local candidate="$1"
    local expected_version="$2"
    local expected_target="$3"
    local reported=""
    local expected=""
    reported="$("$candidate" bootstrap self-check 2>/dev/null)" || return 1
    expected="{\"schema_version\":1,\"version\":\"$expected_version\",\"target\":\"$expected_target\"}"
    [ "$reported" = "$expected" ]
}

find_sha_command() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha_command="sha256sum"
    elif command -v shasum >/dev/null 2>&1; then
        sha_command="shasum"
    else
        die "required SHA-256 tool is missing: install sha256sum or shasum"
    fi
}

require_commands() {
    local command_name=""
    for command_name in awk chmod cmp dd gh gzip kill ln mkdir mktemp mv rm rmdir sed sleep sort tar tr uname wc; do
        command -v "$command_name" >/dev/null 2>&1 || die "required tool is missing: $command_name"
    done
    find_sha_command
    gh release verify --help >/dev/null 2>&1 || die "GitHub CLI is too old: gh release verify is required"
    gh attestation verify --help >/dev/null 2>&1 || die "GitHub CLI is too old: gh attestation verify is required"
    gh release view --help 2>/dev/null | awk '/isImmutable/ { found = 1 } END { exit(found ? 0 : 1) }' || die "GitHub CLI is too old: immutable release metadata is required"
}

sha256_file() {
    local path="$1"
    local digest=""
    if [ "$sha_command" = "sha256sum" ]; then
        digest="$(sha256sum "$path" | awk '{ print $1 }')"
    else
        digest="$(shasum -a 256 "$path" | awk '{ print $1 }')"
    fi
    case "$digest" in
        *[!0-9a-f]*|'') die "SHA-256 tool returned an invalid digest for ${path##*/}" ;;
    esac
    [ "${#digest}" -eq 64 ] || die "SHA-256 tool returned an invalid digest length for ${path##*/}"
    printf '%s\n' "$digest"
}

acquire_lock() {
    local attempts=0
    local observed_owner=""
    local moved_owner=""
    local stale_claim=""
    mkdir -p -- "$plugin_data"
    [ -d "$plugin_data" ] && [ ! -L "$plugin_data" ] || die "plugin data root is not a real directory"
    chmod 700 "$plugin_data"
    lock_dir="$plugin_data/bootstrap.lock"
    while ! mkdir "$lock_dir" 2>/dev/null; do
        [ -d "$lock_dir" ] && [ ! -L "$lock_dir" ] || die "bootstrap lock path is unsafe"
        observed_owner="$(read_lock_owner "$lock_dir/owner" 2>/dev/null || true)"
        if [ -n "$observed_owner" ] && ! kill -0 "$observed_owner" 2>/dev/null; then
            stale_claim="$plugin_data/.bootstrap-lock-stale.$$"
            [ ! -e "$stale_claim" ] && [ ! -L "$stale_claim" ] || die "stale-lock claim path already exists"
            if mv "$lock_dir" "$stale_claim" 2>/dev/null; then
                moved_owner="$(read_lock_owner "$stale_claim/owner" 2>/dev/null || true)"
                if [ "$moved_owner" != "$observed_owner" ]; then
                    [ -e "$lock_dir" ] || mv "$stale_claim" "$lock_dir"
                else
                    rm -f -- "$stale_claim/owner"
                    if ! rmdir "$stale_claim"; then
                        [ -e "$lock_dir" ] || mv "$stale_claim" "$lock_dir"
                        die "stale bootstrap lock contains unexpected files"
                    fi
                fi
            fi
        elif [ -z "$observed_owner" ] && [ "$attempts" -ge 2 ]; then
            rmdir "$lock_dir" 2>/dev/null || true
        fi
        attempts=$((attempts + 1))
        [ "$attempts" -lt "$LOCK_WAIT_SECONDS" ] || die "timed out waiting for another larch bootstrap; retry after it exits"
        sleep 1
    done
    lock_held=true
    umask 077
    printf '%s\n' "$$" > "$lock_dir/owner"
    [ "$(read_lock_owner "$lock_dir/owner")" = "$$" ] || die "bootstrap lock ownership could not be verified"
}

write_expected_release_assets() {
    local version="$1"
    local output="$2"
    printf '%s\n' \
        "larch-v$version-SHA256SUMS" \
        "larch-v$version-aarch64-apple-darwin.tar.gz" \
        "larch-v$version-manifest.json" | sort > "$output"
}

# Call from a function body, never inside a command substitution: `die` must run
# in the main shell so one clear message replaces the generic ERR-trap report.
require_commit_sha() {
    local label="$1"
    local sha="$2"
    case "$sha" in
        *[!0-9a-f]*|'') die "$label is invalid" ;;
    esac
    [ "${#sha}" -eq 40 ] || die "$label has an invalid length"
}

# Prove the plugin content a pinned install would fetch and the binary this
# release ships come from one commit, before any plugin state is mutated.
verify_release_pin() {
    local tag="$1"
    local tag_commit="$2"
    local pin_commit=""
    pin_commit="$(gh api "repos/$RELEASE_REPO/git/ref/heads/$RELEASE_PIN_REF" --jq '.object.sha' 2>/dev/null || true)"
    [ -n "$pin_commit" ] || die "release pin branch refs/heads/$RELEASE_PIN_REF could not be read; the marketplace descriptor pins installed plugin content to it"
    require_commit_sha "release pin commit" "$pin_commit"
    if [ "$pin_commit" != "$tag_commit" ]; then
        die "plugin content and executable would come from different commits: refs/heads/$RELEASE_PIN_REF is at $pin_commit but $tag is at $tag_commit. Retry after the in-flight release finishes advancing the pin."
    fi
    printf 'LARCH_PREFLIGHT_PIN_VERIFIED=true\n'
}

verify_release_surface() {
    local version="$1"
    local tag="$2"
    local release_info="$stage_dir/release-info.txt"
    local actual_assets="$stage_dir/release-assets.txt"
    local expected_assets="$stage_dir/expected-assets.txt"
    gh release verify "$tag" --repo "$RELEASE_REPO" >/dev/null
    gh release view "$tag" --repo "$RELEASE_REPO" \
        --json tagName,isImmutable,isDraft,isPrerelease,assets \
        --jq '.tagName, (.isImmutable | tostring), (.isDraft | tostring), (.isPrerelease | tostring), (.assets[].name)' > "$release_info"
    [ "$(sed -n '1p' "$release_info")" = "$tag" ] || die "release tag identity mismatch"
    [ "$(sed -n '2p' "$release_info")" = "true" ] || die "release is not immutable"
    [ "$(sed -n '3p' "$release_info")" = "false" ] || die "release is still a draft"
    [ "$(sed -n '4p' "$release_info")" = "false" ] || die "release is a prerelease"
    sed -n '5,$p' "$release_info" | sort > "$actual_assets"
    write_expected_release_assets "$version" "$expected_assets"
    cmp -s "$actual_assets" "$expected_assets" || die "release asset allowlist mismatch"
}

validate_checksums() {
    local path="$1"
    local version="$2"
    local target="$3"
    awk -v version="$version" -v selected="$target" '
        function fail() { exit 1 }
        {
            if (NR > 2 || length($0) < 67) fail()
            digest = substr($0, 1, 64)
            separator = substr($0, 65, 2)
            name = substr($0, 67)
            if (digest !~ /^[0-9a-f]+$/ || length(digest) != 64 || separator != "  ") fail()
            if (NR == 1) {
                target = "aarch64-apple-darwin"
                expected = "larch-v" version "-" target ".tar.gz"
                if (name != expected) fail()
                if (target == selected) selected_digest = digest
            } else {
                if (name != "larch-v" version "-manifest.json") fail()
                manifest_digest = digest
            }
        }
        END {
            if (NR != 2 || selected_digest == "" || manifest_digest == "") exit 1
            print manifest_digest, selected_digest
        }
    ' "$path"
}

validate_manifest() {
    local path="$1"
    local version="$2"
    local tag="$3"
    local source_commit="$4"
    local selected_target="$5"
    awk -v version="$version" -v tag="$tag" -v commit="$source_commit" -v selected="$selected_target" '
        function fail() { exit 1 }
        function exact(expected) { if ($0 != expected) fail() }
        NR == 1 { exact("{"); next }
        NR == 2 { exact("  \"schema_version\": 1,"); next }
        NR == 3 { exact("  \"plugin_version\": \"" version "\","); next }
        NR == 4 { exact("  \"tag\": \"" tag "\","); next }
        NR == 5 { exact("  \"source_commit\": \"" commit "\","); next }
        NR == 6 { exact("  \"assets\": ["); next }
        NR >= 7 && NR <= 17 {
            position = NR - 6
            target = "aarch64-apple-darwin"
            if (position == 1) exact("    {")
            else if (position == 2) exact("      \"target\": \"" target "\",")
            else if (position == 3) exact("      \"archive\": \"larch-v" version "-" target ".tar.gz\",")
            else if (position == 4) {
                if ($0 !~ /^      "byte_size": [1-9][0-9]*,$/) fail()
                value = $0
                sub(/^      "byte_size": /, "", value)
                sub(/,$/, "", value)
                if (target == selected) selected_size = value
            }
            else if (position == 5) {
                if ($0 !~ /^      "sha256": "[0-9a-f]+",$/) fail()
                value = $0
                sub(/^      "sha256": "/, "", value)
                sub(/",$/, "", value)
                if (length(value) != 64) fail()
                if (target == selected) selected_digest = value
            }
            else if (position == 6) exact("      \"binary_path\": \"larch\",")
            else if (position == 7) exact("      \"minimum_os_or_libc\": {")
            else if (position == 8) exact("        \"kind\": \"macos\",")
            else if (position == 9) exact("        \"version\": \"11.0\"")
            else if (position == 10) exact("      }")
            else exact("    }")
            next
        }
        NR == 18 { exact("  ]"); next }
        NR == 19 { exact("}"); next }
        { fail() }
        END {
            if (NR != 19 || selected_size == "" || selected_digest == "") exit 1
            print selected_size, selected_digest
        }
    ' "$path"
}

header_text() {
    local tar_path="$1"
    local offset="$2"
    local length="$3"
    dd if="$tar_path" bs=1 skip="$offset" count="$length" 2>/dev/null | tr -d '\000'
}

header_octal_size() {
    local tar_path="$1"
    local header_offset="$2"
    local raw=""
    raw="$(dd if="$tar_path" bs=1 skip="$((header_offset + 124))" count=12 2>/dev/null | tr -d '\000 ')"
    case "$raw" in
        *[!0-7]*|'') die "archive contains an invalid tar size field" ;;
    esac
    printf '%s\n' "$((8#$raw))"
}

validate_tar_header() {
    local tar_path="$1"
    local header_offset="$2"
    local expected_name="$3"
    [ "$(header_text "$tar_path" "$header_offset" 100)" = "$expected_name" ] || die "archive member name allowlist mismatch"
    [ "$(header_text "$tar_path" "$((header_offset + 156))" 1)" = "0" ] || die "archive contains a symlink or special file"
    [ -z "$(header_text "$tar_path" "$((header_offset + 157))" 100)" ] || die "archive member has an unexpected link target"
    [ -z "$(header_text "$tar_path" "$((header_offset + 345))" 155)" ] || die "archive member has an unexpected path prefix"
}

validate_and_extract_archive() {
    local archive="$1"
    local output_binary="$2"
    local tar_path="$stage_dir/archive.tar"
    local members="$stage_dir/archive-members.txt"
    local expected_members="$stage_dir/expected-members.txt"
    local first_size=0
    local second_offset=0
    local second_size=0
    local trailer_offset=0
    local tar_size=0
    local nonzero_trailer=0
    gzip -dc "$archive" > "$tar_path"
    tar -tzf "$archive" > "$members"
    printf 'larch\nLICENSE\n' > "$expected_members"
    cmp -s "$members" "$expected_members" || die "archive member allowlist mismatch"
    validate_tar_header "$tar_path" 0 "larch"
    first_size="$(header_octal_size "$tar_path" 0)"
    [ "$first_size" -gt 0 ] || die "archive executable is empty"
    second_offset=$((512 + ((first_size + 511) / 512) * 512))
    validate_tar_header "$tar_path" "$second_offset" "LICENSE"
    second_size="$(header_octal_size "$tar_path" "$second_offset")"
    [ "$second_size" -gt 0 ] || die "archive license is empty"
    trailer_offset=$((second_offset + 512 + ((second_size + 511) / 512) * 512))
    tar_size="$(wc -c < "$tar_path" | tr -d '[:space:]')"
    [ "$tar_size" -ge $((trailer_offset + 1024)) ] || die "archive is missing the tar end marker"
    [ $((tar_size % 512)) -eq 0 ] || die "archive tar size is not block aligned"
    nonzero_trailer="$(dd if="$tar_path" bs=1 skip="$trailer_offset" 2>/dev/null | tr -d '\000' | wc -c | tr -d '[:space:]')"
    [ "$nonzero_trailer" -eq 0 ] || die "archive contains unexpected trailing data"
    umask 077
    tar -xOzf "$archive" larch > "$output_binary"
    chmod 755 "$output_binary"
    [ -f "$output_binary" ] && [ ! -L "$output_binary" ] && [ -x "$output_binary" ] || die "staged executable is not a regular executable file"
}

verify_download_set() {
    local download_dir="$1"
    local manifest_name="$2"
    local checksums_name="$3"
    local archive_name="$4"
    local entry=""
    local name=""
    local count=0
    for entry in "$download_dir"/* "$download_dir"/.[!.]* "$download_dir"/..?*; do
        if [ ! -e "$entry" ] && [ ! -L "$entry" ]; then
            continue
        fi
        count=$((count + 1))
        [ -f "$entry" ] && [ ! -L "$entry" ] || die "download staging contains a non-regular entry"
        name="${entry##*/}"
        case "$name" in
            "$manifest_name"|"$checksums_name"|"$archive_name") ;;
            *) die "download staging contains an unexpected asset: $name" ;;
        esac
    done
    [ "$count" -eq 3 ] || die "download staging does not contain exactly three requested assets"
}

install_release_binary() {
    local version="$1"
    local target="$2"
    local publish_binary="${3:-true}"
    local verify_pin="${4:-false}"
    local tag="v$version"
    local source_commit=""
    local download_dir=""
    local manifest_name="larch-v$version-manifest.json"
    local checksums_name="larch-v$version-SHA256SUMS"
    local archive_name="larch-v$version-$target.tar.gz"
    local manifest_path=""
    local checksums_path=""
    local archive_path=""
    local checksum_record=""
    local manifest_record=""
    local manifest_checksum=""
    local archive_checksum=""
    local archive_size=""
    local archive_manifest_digest=""
    local actual_size=""
    local actual_digest=""
    local staged_binary=""
    local previous_binary=""

    require_release_install_target "$target"
    verify_release_surface "$version" "$tag"
    source_commit="$(gh api "repos/$RELEASE_REPO/commits/$tag" --jq '.sha')"
    require_commit_sha "release source commit" "$source_commit"
    if [ "$verify_pin" = true ]; then
        verify_release_pin "$tag" "$source_commit"
    fi

    download_dir="$stage_dir/download"
    mkdir "$download_dir"
    gh release download "$tag" --repo "$RELEASE_REPO" --dir "$download_dir" \
        --pattern "$manifest_name" --pattern "$checksums_name" --pattern "$archive_name"
    verify_download_set "$download_dir" "$manifest_name" "$checksums_name" "$archive_name"
    manifest_path="$download_dir/$manifest_name"
    checksums_path="$download_dir/$checksums_name"
    archive_path="$download_dir/$archive_name"

    gh attestation verify "$manifest_path" --repo "$RELEASE_REPO" --signer-workflow "$RELEASE_WORKFLOW" \
        --source-ref "refs/tags/$tag" --source-digest "$source_commit" --deny-self-hosted-runners >/dev/null
    gh attestation verify "$checksums_path" --repo "$RELEASE_REPO" --signer-workflow "$RELEASE_WORKFLOW" \
        --source-ref "refs/tags/$tag" --source-digest "$source_commit" --deny-self-hosted-runners >/dev/null
    gh attestation verify "$archive_path" --repo "$RELEASE_REPO" --signer-workflow "$RELEASE_WORKFLOW" \
        --source-ref "refs/tags/$tag" --source-digest "$source_commit" --deny-self-hosted-runners >/dev/null

    if ! checksum_record="$(validate_checksums "$checksums_path" "$version" "$target")"; then
        die "checksum file violates the release schema"
    fi
    case "$checksum_record" in
        *' '*) ;;
        *) die "checksum parser returned malformed data" ;;
    esac
    manifest_checksum="${checksum_record%% *}"
    archive_checksum="${checksum_record#* }"
    case "$archive_checksum" in
        *' '*) die "checksum parser returned malformed data" ;;
    esac
    [ "$(sha256_file "$manifest_path")" = "$manifest_checksum" ] || die "manifest SHA-256 digest mismatch"

    if ! manifest_record="$(validate_manifest "$manifest_path" "$version" "$tag" "$source_commit" "$target")"; then
        die "manifest violates the strict schema or release identity"
    fi
    case "$manifest_record" in
        *' '*) ;;
        *) die "manifest parser returned malformed data" ;;
    esac
    archive_size="${manifest_record%% *}"
    archive_manifest_digest="${manifest_record#* }"
    case "$archive_manifest_digest" in
        *' '*) die "manifest parser returned malformed data" ;;
    esac
    [ "$archive_manifest_digest" = "$archive_checksum" ] || die "archive digest differs between manifest and checksum file"
    actual_size="$(wc -c < "$archive_path" | tr -d '[:space:]')"
    [ "$actual_size" = "$archive_size" ] || die "archive byte size does not match the manifest"
    actual_digest="$(sha256_file "$archive_path")"
    [ "$actual_digest" = "$archive_manifest_digest" ] || die "archive SHA-256 digest mismatch"

    staged_binary="$stage_dir/larch.staged"
    validate_and_extract_archive "$archive_path" "$staged_binary"
    binary_matches_version "$staged_binary" "$version" || die "staged executable reports the wrong version"
    binary_passes_self_check "$staged_binary" "$version" "$target" || die "staged executable failed its machine-readable self-check"

    if [ "$publish_binary" = false ]; then
        return 0
    fi

    if [ -e "$binary_path" ] || [ -L "$binary_path" ]; then
        [ -f "$binary_path" ] && [ ! -L "$binary_path" ] || die "existing larch binary is not a regular file"
        previous_binary="$stage_dir/larch.previous"
        ln "$binary_path" "$previous_binary"
    fi
    mv -f "$staged_binary" "$binary_path"
    if ! binary_matches_version "$binary_path" "$version" || ! binary_passes_self_check "$binary_path" "$version" "$target"; then
        if [ -n "$previous_binary" ] && [ -f "$previous_binary" ]; then
            mv -f "$previous_binary" "$binary_path"
        fi
        die "installed executable failed post-install verification"
    fi
}

# Verify the release $1 as an install does, and publish nothing. With $2
# false it may be an earlier release than the pinned one.
preflight_release() {
    local version="$1"
    local verify_pin="$2"
    local target=""

    validate_release_version "$version"
    plugin_data="${CLAUDE_PLUGIN_DATA:-}"
    [ -n "$plugin_data" ] || die "CLAUDE_PLUGIN_DATA is required for release preflight staging"
    while [ "$plugin_data" != "/" ] && [ "${plugin_data%/}" != "$plugin_data" ]; do
        plugin_data="${plugin_data%/}"
    done
    validate_absolute_path "CLAUDE_PLUGIN_DATA" "$plugin_data"
    require_commands
    acquire_lock
    target="$(resolve_target)"
    stage_parent="$plugin_data"
    stage_dir="$(mktemp -d "$stage_parent/.larch-bootstrap.XXXXXX")"
    case "$stage_dir" in
        "$stage_parent"/.larch-bootstrap.*) ;;
        *) die "mktemp returned a preflight path outside plugin data" ;;
    esac
    [ -d "$stage_dir" ] && [ ! -L "$stage_dir" ] || die "release preflight staging path is unsafe"
    install_release_binary "$version" "$target" false "$verify_pin"
    printf 'LARCH_PREFLIGHT_VERSION=%s\n' "$version"
    if [ "$verify_pin" = false ]; then
        printf 'LARCH_RELEASE_EXECUTABLE=%s\n' "$(sha256_file "$stage_dir/larch.staged")"
    fi
}

latest_stable_version() {
    local version=""
    command -v gh >/dev/null 2>&1 || die "required tool is missing: gh"
    gh api --help >/dev/null 2>&1 || die "GitHub CLI is too old: gh api is required"
    # This repository exceeds GitHub's 1,000-result pagination ceiling. The
    # dedicated endpoint is bounded and excludes drafts and prereleases.
    version="$(
        gh api "repos/$RELEASE_REPO/releases/latest" --jq '.tag_name' |
            awk '{ sub(/^v/, ""); if (found == "" && $0 ~ /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/) found = $0 } END { if (found != "") print found }'
    )"
    [ -n "$version" ] || die "GitHub returned no valid stable larch release tags"
    validate_release_version "$version"
    printf 'LARCH_STABLE_VERSION=%s\n' "$version"
}

run_binary() {
    local candidate="$1"
    shift
    cleanup
    trap - EXIT ERR
    if [ "${1:-}" = implement-epic ] && [ "${2:-}" = loop-end ] && [ -f "$epic_loop/sessions.tsv" ] \
        && [ "$(real_directory "$CLAUDE_PLUGIN_ROOT")" != "$(resolve_plugin_root_from_script)" ]; then
        run_loop_end "$candidate" "$@"
    fi
    exec "$candidate" "$@"
    die "verified larch executable could not be started"
}

# Run `loop-end` of another installation than this script's, whose larch may
# not keep its `resume` line in the loop's `resume` file, and keep it there.
# Its output and its exit code pass through unchanged.
run_loop_end() {
    local output="" status=0 kept="" file="$epic_loop/resume"
    # The last stop's command is no longer the loop's once this one is judged.
    if [ "$(last_verdict "$epic_loop")" = - ]; then
        rm -f -- "$file" 2>/dev/null || true
    fi
    if output="$(if "$@"; then status=0; else status=$?; fi; printf x; exit "$status")"; then
        status=0
    else
        status=$?
    fi
    printf '%s' "${output%x}" || true
    [ "$status" -eq 0 ] || exit "$status"
    kept="$(printf '%s' "${output%x}" | awk -F '\t' '$1 == "resume" && !found++ { print $2 }')" || kept=""
    # No command is left to a limit that is exhausted or unknown: that
    # `loop-end` kept the epic and its continuation itself.
    if [ -z "$kept" ] && printf '%s' "${output%x}" | awk -F '\t' '$1 == "exhausted" || $1 == "unknown" { found = 1 } END { exit !found }'; then
        exit 0
    fi
    if [ -d "$file" ] || ! { printf '%s' "${kept:+$kept
}" > "$file.$$" && mv -f -- "$file.$$" "$file"; } 2>/dev/null; then
        rm -f -- "$file.$$" "$file" 2>/dev/null || true
        printf 'larch bootstrap: %s cannot be written: keep the resume line above\n' "$file" >&2
    fi
    exit 0
}

# The value of the first `key<TAB>value` line of a file; empty without one.
tab_value() {
    awk -F '\t' -v key="$2" '$1 == key { print $2; exit }' "$1" 2>/dev/null || true
}

first_line() {
    head -n 1 "$1" 2>/dev/null || true
}

# The verdict of the last session in the ledger of the loop directory $1.
last_verdict() {
    awk -F '\t' 'END { print $6 }' "$1/sessions.tsv" 2>/dev/null || true
}

# The real path of a directory; empty when it cannot be entered.
real_directory() {
    (CDPATH='' cd -- "$1" 2>/dev/null && pwd -P) || true
}

# What the command `loop-end` kept in the loop $1's `resume` file names after
# the epic: its $2, `continuation` or `limit`. Empty when it names none.
resumed() {
    local rest="" limit=""
    rest="$(first_line "$1/resume")"
    case "$rest" in
        "/implement-epic "*" "*) rest="${rest#/implement-epic }"; rest=" ${rest#* }" ;;
        *) return 0 ;;
    esac
    case "$rest" in *" --limit "*) limit="${rest##* --limit }"; rest="${rest% --limit *}" ;; esac
    if [ "$2" = limit ]; then
        printf '%s\n' "$limit"
    else
        printf '%s\n' "${rest# }"
    fi
}

# How the epic argument $1 names the epic $2, whose loop directory is $3:
# `sure` for a full GitHub reference, which is github.com's, or a URL, when
# the host in the directory's name is its host too; `unsure` for a number or a
# `<group>&<n>`, whose project or host larch alone resolves; nothing when it
# names another. An empty $3 leaves the host out.
epic_match() {
    local epic="" named="" number="" host="" sign=""
    epic="$(printf '%s' "$1" | LC_ALL=C tr '[:upper:]' '[:lower:]' | LC_ALL=C sed -E 's/^[[:space:]]+//; s/[[:space:]]+$//')"
    named="$(printf '%s' "$2" | LC_ALL=C tr '[:upper:]' '[:lower:]')"
    [ -n "$named" ] || return 0
    case "$epic" in
        https://*/*)
            epic="${epic#https://}"
            epic="$(printf '%s' "${epic%%[?#]*}" | LC_ALL=C sed -E 's,/+$,,')"
            host="${epic%%/*}"
            host="${host%:443}"
            epic="${epic#*/}"
            case "$epic" in
                groups/*/-/epics/*|groups/*/-/work_items/*)
                    epic="${epic#groups/}"
                    epic="${epic%%/-/*}&${epic##*/}"
                    ;;
                */issues/*) epic="${epic%/issues/*}#${epic##*/}" ;;
                *) return 0 ;;
            esac
            ;;
        ?*"#"*) host="github.com" ;;
    esac
    epic="$(printf '%s' "$epic" | LC_ALL=C sed -E 's,(^|[#&])0+([0-9]+)$,\1\2,')"
    if [ -n "$host" ]; then
        [ "$epic" = "$named" ] || return 0
        case "$3" in
            ''|*/"loop-$(printf '%s' "$host" | sed 's/:/_3a/')_2f"*) printf 'sure\n' ;;
        esac
        return 0
    fi
    number="${named##*[!0-9]}"
    sign="${named%"$number"}"
    sign="${sign##*[!#&]}"
    case "$epic" in "$named"|"$number"|"$sign$number") printf 'unsure\n' ;; esac
}

# The loop directories under a scratch directory that a `loop-start` of the
# epic goes on with, one `<how it is matched> <directory> <file>` line each: a
# loop whose last session ended `done`, or that never had one, starts afresh
# on any installation. So does one that ended at its limit, unless the
# command `loop-end` kept names a continuation the epic does not hold: that is
# the `<file>`, else `-`.
loops_going_on() {
    local dir="" entry="" how="" file=""
    for dir in "$1"/implement-epic/loop-*; do
        [ -f "$dir/epic" ] || continue
        how="$(epic_match "$2" "$(first_line "$dir/epic")" "$dir")"
        [ -n "$how" ] || continue
        file=-
        if [ -s "$dir/sessions.tsv" ]; then
            case "$(last_verdict "$dir")" in
                done) continue ;;
                limit)
                    file="$(resumed "$dir" continuation)"
                    [ -n "$file" ] || continue
                    ;;
            esac
            printf '%s\t%s\t%s\n' "$how" "$dir" "$file"
            continue
        fi
        for entry in "$dir"/session-*; do
            [ -e "$entry" ] || continue
            printf '%s\t%s\t%s\n' "$how" "$dir" "$file"
            break
        done
    done
}

# The run directory under a scratch directory that holds a continuation file.
run_of_continuation() {
    local base="" held=""
    base="$(real_directory "$1/implement-epic")"
    held="$(real_directory "$(dirname -- "$2")")"
    [ -n "$base" ] || return 0
    case "$held" in
        "$base"/*) held="${held#"$base"/}"; printf '%s\n' "$base/${held%%/*}" ;;
    esac
}

# The pins that hold a verb of the run $1, or of the loop $2 alone, one
# `<directory> <key> <loop>` line each. The loop's own counts, by its
# directory, with the run's copy when that differs. Once the loop has begun a
# later run, the copy alone holds the earlier one, by the loop's id then, when
# the ledger has its session.
pins_of() {
    local run="$1"
    local loop="$2"
    local of_run="" now="" real=""
    if [ -n "$run" ]; then
        loop="$(tab_value "$run/run.tsv" loop)"
        of_run="$(tab_value "$run/run.tsv" loop_id)"
        [ -e "$run/installation.tsv" ] || run=""
    fi
    [ -z "$loop" ] || real="$(real_directory "$loop")"
    now="$(first_line "$loop/loop")"
    if [ -n "$run" ] && [ -n "$now" ] && [ -n "$of_run" ] && [ "$now" != "$of_run" ] \
        && awk -F '\t' -v id="$(tab_value "$run/run.tsv" id)" -v of="$of_run" \
            '$2 == id && $3 == of { found = 1 } END { exit !found }' "$loop/sessions.tsv" 2>/dev/null; then
        printf '%s\t%s\t%s\n' "$run" "$of_run" "${real:--}"
        return 0
    fi
    if [ -n "$real" ] && [ -e "$loop/installation.tsv" ]; then
        printf '%s\t%s\t%s\n' "$loop" "$real" "$real"
        if [ -z "$run" ] || cmp -s "$run/installation.tsv" "$loop/installation.tsv"; then
            return 0
        fi
    fi
    # No record vouches for this copy, so it runs no other installation.
    [ -z "$run" ] || printf '%s\t-\t%s\n' "$run" "${real:--}"
}

# The pins of the run that holds the continuation file $1, as `pins_of` prints
# them, each with how the requested epic is matched. A run of another epic has
# none: larch refuses it. A run that keeps a pin, whose `run.tsv` or loop is
# not of its epic, is held by its own copy alone, with the key `!`.
pins_of_continuation() {
    local run="" epic="" loop="" how=""
    run="$(run_of_continuation "$epic_scratch" "$1")"
    epic="$(first_line "$run/epic")"
    [ -n "$run" ] && [ -n "$epic" ] || return 0
    how="$(epic_match "$epic_epic" "$epic" "")"
    [ -n "$how" ] || return 0
    loop="$(tab_value "$run/run.tsv" loop)"
    if [ -n "$loop" ] && [ "$(tab_value "$run/run.tsv" epic)" = "$epic" ] \
        && [ "$(first_line "$loop/epic")" = "$epic" ] \
        && [ -n "$(epic_match "$epic_epic" "$epic" "$loop")" ]; then
        pins_of "$run" "" | matched_as "$how"
    elif [ -e "$run/installation.tsv" ]; then
        printf '%s\t!\t%s\t%s\n' "$run" "${loop:--}" "$how"
    fi
}

# Each line of stdin with the cell $1 added.
matched_as() {
    awk -v how="$1" '{ print $0 "\t" how }'
}

# The options of an `implement-epic` command this script reads, each into the
# variable `epic_<option>`.
read_epic_options() {
    local flag="" value=""
    while [ "$#" -gt 0 ]; do
        flag="$1"
        value="${2:-}"
        case "$flag" in --*=*) value="${flag#*=}"; flag="${flag%%=*}" ;; esac
        case "$flag" in
            --run) epic_run="$value" ;;
            --loop) epic_loop="$value" ;;
            --dir|--step-dir)
                # A step directory is `<run>/steps/<step>`.
                value="${value%/}"
                value="${value%/*}"
                epic_run="${value%/*}"
                ;;
            --scratch) epic_scratch="$value" ;;
            --epic) epic_epic="$value" ;;
            --continuation) epic_continuation="$value" ;;
            --limit) epic_limit="$value" ;;
        esac
        shift
    done
}

# The pins an `implement-epic` command is held to, as `pins_of` prints them,
# each with `sure` or `unsure`, how its epic is matched. The verbs that work
# with any installed larch have none.
pins_of_command() {
    local verb="$1"
    local loops="" how="" loop="" file=""
    case "$verb" in stop-jobs|loop-hold|migrate) return 0 ;; esac
    if [ "$verb" = approvals ] && [ "${2:-}" = restore ]; then
        return 0
    fi
    if [ "$verb" != loop-start ]; then
        [ -z "$epic_run$epic_loop" ] || pins_of "$epic_run" "$epic_loop" | matched_as sure
        return 0
    fi
    [ -n "$epic_scratch" ] && [ -n "$epic_epic" ] || return 0
    loops="$(loops_going_on "$epic_scratch" "$epic_epic")"
    while IFS="$(printf '\t')" read -r how loop file; do
        if [ "$file" = - ]; then
            pins_of "" "$loop" | matched_as "$how"
        elif [ -n "$file" ] && [ -z "$epic_continuation" ]; then
            pins_of_continuation "$file"
        fi
    done <<EOF_LOOPS
$loops
EOF_LOOPS
    [ -z "$epic_continuation" ] || pins_of_continuation "$epic_continuation"
}

# Whether the plugin at $1 can restore approvals: its script and its
# executable are there and may run.
can_restore() {
    local file=""
    for file in scripts/larch.sh bin/larch; do
        [ -f "$1/$file" ] && [ ! -L "$1/$file" ] && [ -x "$1/$file" ] || return 1
    done
    [ -d "$1/skills/implement-epic/references/v2" ] \
        && (read_plugin_version "$1/.claude-plugin/plugin.json") >/dev/null 2>&1
}

# An installed larch that can restore approvals: this plugin unless its
# executable $1 is the one refused, else this script's own, else another in
# the same plugin cache, never the one at $3 that the refused run needs.
restoring_root() {
    local candidate="$1"
    local rejected="$2"
    local dir="" found=""
    # The last one that can is taken.
    for dir in "$(dirname -- "$plugin_root")"/* "$(resolve_plugin_root_from_script)" "$plugin_root"; do
        [ "$dir" = "$plugin_root" ] || [ "$(real_directory "$dir")" != "$3" ] || continue
        if [ "$rejected" = true ] && [ "$candidate" -ef "$dir/bin/larch" ]; then
            continue
        fi
        ! can_restore "$dir" || found="$dir"
    done
    [ -z "$found" ] || printf '%s\n' "$found"
}

# Refuse a command whose pin in the directory $1, of the loop $2, the
# executable $3 does not meet; $5 is whether that executable is itself wrong.
# The commands it gives name their installation, whatever the environment.
refuse_pinned() {
    local dir="$1"
    local loop="$2"
    local candidate="$3"
    local why="$4"
    local rejected="${5:-true}"
    local pin="$dir/installation.tsv"
    local root="" epic="" start="" resume="" restore="" session="" matched="" file="$epic_continuation" limit="$epic_limit"
    root="$(tab_value "$pin" root)"
    epic="$(first_line "$dir/epic")"
    epic="${epic:-<epic>}"
    restore="$(restoring_root "$candidate" "$rejected" "$root")"
    root="${root:-<its directory>}"
    if [ -n "$restore" ]; then
        restore="run \`CLAUDE_PLUGIN_ROOT=\"$restore\" env -u LARCH_BINARY \"$restore/scripts/larch.sh\" implement-epic approvals restore\`, which works with any installed larch"
    else
        restore="run \`implement-epic approvals restore\` with any larch that works, before anything else of the run"
    fi
    session="$(last_verdict "$loop")"
    if [ "$session" != - ]; then
        file="${file:-$(resumed "$loop" continuation)}"
        limit="${limit:-$(resumed "$loop" limit)}"
    fi
    start="/implement-epic $epic${file:+ $file}${limit:+ --limit $limit}"
    resume="resume with \`claude --plugin-dir $root\`"
    if [ "$session" = - ]; then
        session="$(awk -F '\t' 'END { print $1 }' "$loop/sessions.tsv")"
        resume="$resume: session $session is not concluded, so once its agent has ended run \`CLAUDE_PLUGIN_ROOT=\"$root\" env -u LARCH_BINARY \"$root/scripts/larch.sh\" implement-epic loop-end --loop \"$loop\"\` first and settle what it asks, then the command of its \`resume\` line; after an \`exhausted\` or \`unknown\` line going on takes a new \`--limit <n>\` from the operator, and only when it prints none of the three, \`$start\`"
    else
        resume="$resume and \`$start\`"
    fi
    if [ "$held_how" = unsure ]; then
        matched=" \`$epic_epic\` alone does not say whose epic it is, and it matched $epic: give the full reference or the URL of the epic you mean."
    fi
    printf 'refused the run of %s keeps the installation it started with: it needs larch %s (executable %s) at %s, as %s records; found %s (%s). First, in case an approval restoration is outstanding, %s. Restore the required installation, unchanged, then %s.%s Nothing was run, installed or changed.\n' \
        "$epic" "$(tab_value "$pin" version)" "$(tab_value "$pin" executable)" "$root" "$pin" \
        "$candidate" "$why" "$restore" "$resume" "$matched" >&2
    exit 1
}

# Whether `loop-start` recorded, on this machine, the pin $3 for the loop or
# the loop id $2 of the epic $1.
is_recorded() {
    local state="${XDG_STATE_HOME:-}"
    case "$state" in /*) ;; *) state="${HOME:-}/.local/state" ;; esac
    awk -F '\t' -v key="$2" -v sha="$(sha256_file "$3")" \
        '$1 == key && $2 == sha { found = 1 } END { exit !found }' \
        "$state/larch/implement-epic/installations/$(printf '%s' "$1" | sha256_file /dev/stdin)" 2>/dev/null
}

# Each installed file of the plugin root $1 that a run reads, as `<sha> <path>`
# lines in order, those whose settings the pin $2 saved left out.
installed_files() (
    parts=""
    CDPATH='' cd -- "$1" || exit 1
    for part in .claude-plugin agents docs hooks scripts skills; do
        [ ! -e "$part" ] && [ ! -L "$part" ] || parts="$parts $part"
    done
    [ -n "$parts" ] || exit 0
    digest="$sha_command"
    [ "$digest" = sha256sum ] || digest="shasum -a 256"
    # shellcheck disable=SC2086 # fixed words, split on purpose
    {
        find $parts ! -type d ! -type f -exec printf 'no plain file: %s\n' {} \;
        find $parts -type f ! -name .DS_Store -exec $digest {} +
    } | awk '
        NR == FNR { split($0, cell, "\t"); if (cell[1] == "saved") saved[cell[3]] = 1; next }
        !(substr($0, 67) in saved) { print substr($0, 1, 64) " " substr($0, 67) }
    ' "$2" - | LC_ALL=C sort
)

# What of the installation the pin $1 names is not there unchanged; nothing
# when all of it is.
installation_fault() {
    local pin="$1"
    local root="" needed=""
    root="$(tab_value "$pin" root)"
    if [ ! -d "$root" ] || [ -L "$root" ] || [ -L "$root/bin" ] \
        || [ ! -f "$root/bin/larch" ] || [ -L "$root/bin/larch" ]; then
        printf 'the required one is no longer installed\n'
        return 0
    fi
    if [ "$(sha256_file "$root/bin/larch")" != "$(tab_value "$pin" executable)" ]; then
        printf 'the required one has changed: executable\n'
        return 0
    fi
    needed="$(awk -F '\t' '
        $1 == "saved" { saved[$3] = 1 }
        $1 == "file" { sha[$3] = $2 }
        END { for (path in sha) if (!(path in saved)) print sha[path] " " path }
    ' "$pin" | LC_ALL=C sort)"
    if [ "$(installed_files "$root" "$pin")" != "$needed" ]; then
        printf 'the required one has changed: an installed file\n'
    fi
}

# An /implement-epic run keeps the installation it started with (#9735).
# Before an executable is run or installed for a command of such a run, this
# script finds the run's pin. With a pin of this plugin root, only that very
# executable runs. With a pin of another root in the same plugin cache, whose
# record `loop-start` left here, only that installation runs, once every file
# of it is compared: `kept_root` is its root. An epic argument that does not
# say whose epic it is never chooses one. Else nothing runs. `held_dir`,
# `held_loop` and `held_how` are the pin's, for a later refusal.
check_run_pins() {
    local candidate="$1"
    local here="" pins="" dir="" key="" loop="" pin="" root="" digest="" epic="" why=""
    shift
    [ "${1:-}" = implement-epic ] && [ "$#" -ge 2 ] || return 0
    shift
    read_epic_options "$@"
    pins="$(pins_of_command "$@")"
    [ -n "$pins" ] || return 0
    here="$(real_directory "$plugin_root")"
    find_sha_command
    while IFS="$(printf '\t')" read -r dir key loop held_how; do
        pin="$dir/installation.tsv"
        root="$(tab_value "$pin" root)"
        digest="$(tab_value "$pin" executable)"
        epic="$(first_line "$dir/epic")"
        if [ -z "$root" ] || [ "${#digest}" -ne 64 ]; then
            refuse_pinned "$dir" "$loop" "$candidate" "the run's installation record cannot be read" false
        fi
        if [ -n "$held_dir" ] && [ "$(first_line "$held_dir/epic")" = "$epic" ] \
            && ! cmp -s "$held_dir/installation.tsv" "$pin"; then
            refuse_pinned "$dir" "$loop" "$candidate" "the run and its loop record two installations" false
        fi
        held_dir="$dir"
        held_loop="$loop"
        if [ "$key" = "!" ]; then
            refuse_pinned "$dir" "$loop" "$candidate" "the run, its run.tsv and its loop do not name the same epic" false
        fi
        # shellcheck disable=SC2016 # the backquotes are the message's own
        case "$key" in
            /*) ;;
            # A run's copy is no authority, whichever root it names.
            *)
                is_recorded "$epic" "$key" "$pin" \
                    || refuse_pinned "$dir" "$loop" "$candidate" 'this machine has no record that `loop-start` wrote this installation record' false
                ;;
        esac
        if [ "$root" = "$here" ]; then
            if [ ! -f "$candidate" ] || [ -L "$candidate" ]; then
                refuse_pinned "$dir" "$loop" "$candidate" "no plain executable is there"
            fi
            if [ "$(sha256_file "$candidate")" != "$digest" ]; then
                refuse_pinned "$dir" "$loop" "$candidate" "it is another executable"
            fi
            # Another installation's script guards this one, which may check
            # nothing itself.
            if [ "$root" != "$(resolve_plugin_root_from_script)" ]; then
                why="$(installation_fault "$pin")"
                [ -z "$why" ] || refuse_pinned "$dir" "$loop" "$candidate" "$why"
            fi
            continue
        fi
        if [ "$held_how" = unsure ]; then
            refuse_pinned "$dir" "$loop" "$candidate" "it is another installation" false
        fi
        if [ "$(dirname -- "$root")" != "$(dirname -- "$here")" ]; then
            refuse_pinned "$dir" "$loop" "$candidate" "it is installed at another place" false
        fi
        # shellcheck disable=SC2016 # the backquotes are the message's own
        is_recorded "$epic" "$key" "$pin" \
            || refuse_pinned "$dir" "$loop" "$candidate" 'this machine has no record that `loop-start` wrote this installation record' false
        why="$(installation_fault "$pin")"
        [ -z "$why" ] || refuse_pinned "$dir" "$loop" "$candidate" "$why" false
        kept_root="$root"
    done <<EOF_PINS
$pins
EOF_PINS
}

# When callers invoke this shim by absolute path without exporting
# CLAUDE_PLUGIN_ROOT (direct /design fences), derive the plugin root as the
# parent of this script's resolved scripts/ directory. Explicit CLAUDE_PLUGIN_ROOT
# still wins.
resolve_plugin_root_from_script() {
    local script_path=""
    local scripts_dir=""
    local candidate=""
    script_path="${BASH_SOURCE[0]:-$0}"
    scripts_dir="$(CDPATH='' cd -- "$(dirname -- "$script_path")" && pwd -P)" || die "unable to resolve scripts directory from bootstrap script path"
    candidate="$(CDPATH='' cd -- "$scripts_dir/.." && pwd -P)" || die "unable to derive CLAUDE_PLUGIN_ROOT from script location"
    printf '%s\n' "$candidate"
}

main() {
    local version=""
    local target=""
    local override="${LARCH_BINARY:-}"
    local no_install="${LARCH_BOOTSTRAP_NO_INSTALL:-}"

    if [ "${1:-}" = "--preflight-release" ]; then
        [ "$#" -eq 2 ] || die "--preflight-release requires exactly one version"
        preflight_release "$2" true
        return 0
    fi
    if [ "${1:-}" = "--release-executable" ]; then
        [ "$#" -eq 2 ] || die "--release-executable requires exactly one version"
        preflight_release "$2" false
        return 0
    fi
    if [ "${1:-}" = "--latest-stable-version" ]; then
        [ "$#" -eq 1 ] || die "--latest-stable-version accepts no arguments"
        latest_stable_version
        return 0
    fi

    plugin_root="${CLAUDE_PLUGIN_ROOT:-}"
    if [ -z "$plugin_root" ]; then
        plugin_root="$(resolve_plugin_root_from_script)"
    fi
    while [ "$plugin_root" != "/" ] && [ "${plugin_root%/}" != "$plugin_root" ]; do
        plugin_root="${plugin_root%/}"
    done
    validate_absolute_path "CLAUDE_PLUGIN_ROOT" "$plugin_root"
    [ -d "$plugin_root" ] && [ ! -L "$plugin_root" ] || die "CLAUDE_PLUGIN_ROOT is not a real directory"
    # Export the validated root so the exec'd binary and children see the same
    # value when the shim derived it (or stripped trailing slashes).
    export CLAUDE_PLUGIN_ROOT="$plugin_root"
    check_run_pins "${override:-$plugin_root/bin/larch}" "$@"
    if [ -n "$kept_root" ]; then
        if [ "$2" = loop-start ]; then
            # The driver starts again with the kept installation's own text.
            printf 'installation\t%s\t%s\n' "$kept_root" "$kept_root/skills/implement-epic/SKILL.md"
            return 0
        fi
        export CLAUDE_PLUGIN_ROOT="$kept_root"
        unset LARCH_BINARY
        run_binary "$kept_root/bin/larch" "$@"
    fi
    if ! version="$(read_plugin_version "$plugin_root/.claude-plugin/plugin.json")"; then
        [ -z "$held_dir" ] || refuse_pinned "$held_dir" "$held_loop" "$plugin_root" "its plugin manifest cannot be read"
        exit 1
    fi
    target="$(resolve_target)"

    if [ -n "$override" ]; then
        if [ "$no_install" = "1" ]; then
            (validate_absolute_path "LARCH_BINARY" "$override") 2>/dev/null \
                || exit "$LARCH_NO_INSTALL_EXIT"
        else
            validate_absolute_path "LARCH_BINARY" "$override"
        fi
        if binary_matches_version "$override" "$version" && binary_passes_self_check "$override" "$version" "$target"; then
            run_binary "$override" "$@"
        fi
        [ -z "$held_dir" ] || refuse_pinned "$held_dir" "$held_loop" "$override" "it is the kept executable, and it does not run as the plugin's version"
        [ "$no_install" = "1" ] && exit "$LARCH_NO_INSTALL_EXIT"
        binary_matches_version "$override" "$version" || die "LARCH_BINARY is not an executable for plugin version $version"
        die "LARCH_BINARY self-check does not match $version for $target"
    fi

    bin_dir="$plugin_root/bin"
    binary_path="$bin_dir/larch"
    if [ -e "$binary_path" ] || [ -L "$binary_path" ]; then
        if [ -f "$binary_path" ] && [ ! -L "$binary_path" ] \
            && binary_matches_version "$binary_path" "$version" \
            && binary_passes_self_check "$binary_path" "$version" "$target"; then
            run_binary "$binary_path" "$@"
        fi
        [ "$no_install" = "1" ] && exit "$LARCH_NO_INSTALL_EXIT"
        [ -f "$binary_path" ] && [ ! -L "$binary_path" ] || die "existing larch binary is not a regular file"
    fi

    [ "$no_install" = "1" ] && exit "$LARCH_NO_INSTALL_EXIT"
    [ -z "$held_dir" ] || refuse_pinned "$held_dir" "$held_loop" "$binary_path" "it is the kept executable, and it does not run as the plugin's version"

    if [ -e "$plugin_root/.git" ] || [ -L "$plugin_root/.git" ]; then
        die "local --plugin-dir checkout needs an explicit build: run 'cargo build --locked --release --package larch-cli' and set LARCH_BINARY to target/release/larch"
    fi

    plugin_data="${CLAUDE_PLUGIN_DATA:-}"
    [ -n "$plugin_data" ] || die "CLAUDE_PLUGIN_DATA is required for the bounded bootstrap lock"
    while [ "$plugin_data" != "/" ] && [ "${plugin_data%/}" != "$plugin_data" ]; do
        plugin_data="${plugin_data%/}"
    done
    validate_absolute_path "CLAUDE_PLUGIN_DATA" "$plugin_data"
    require_commands
    acquire_lock

    if [ -e "$binary_path" ] || [ -L "$binary_path" ]; then
        [ -f "$binary_path" ] && [ ! -L "$binary_path" ] || die "existing larch binary is not a regular file"
        if binary_matches_version "$binary_path" "$version" && binary_passes_self_check "$binary_path" "$version" "$target"; then
            run_binary "$binary_path" "$@"
        fi
    fi

    mkdir -p -- "$bin_dir"
    [ -d "$bin_dir" ] && [ ! -L "$bin_dir" ] || die "plugin bin path is not a real directory"
    chmod 700 "$bin_dir"
    stage_parent="$bin_dir"
    stage_dir="$(mktemp -d "$stage_parent/.larch-bootstrap.XXXXXX")"
    case "$stage_dir" in
        "$stage_parent"/.larch-bootstrap.*) ;;
        *) die "mktemp returned a staging path outside the plugin bin directory" ;;
    esac
    [ -d "$stage_dir" ] && [ ! -L "$stage_dir" ] || die "bootstrap staging path is unsafe"
    install_release_binary "$version" "$target"
    run_binary "$binary_path" "$@"
}

main "$@"
