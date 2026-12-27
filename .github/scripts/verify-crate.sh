#!/usr/bin/env bash
# Verify the archive that crates.io received before it is attested.
set -euo pipefail

version=${1:?missing version}
expected=${2:?missing publisher checksum}
if [[ $# -ne 2 || ! $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$ ||
    ! $expected =~ ^[0-9a-f]{64}$ || ! ${GITHUB_SHA:?} =~ ^[0-9a-f]{40}$ ]]; then
    echo "error: invalid klaw version, publisher checksum, or commit" >&2
    exit 2
fi

crate="klaw-$version"
archive="${RUNNER_TEMP:?}/$crate.crate"
# Cargo can finish before the sparse index updates. Allow 390s of the 15-minute job
# for propagation (20 requests of up to 10s and 19 intervals of 10s).
attempts=20
for ((attempt = 1; attempt <= attempts; attempt++)); do
    if index_checksum=$(curl --disable --proto '=https' --fail --silent --show-error --max-time 10 \
        --header 'Cache-Control: no-cache' https://index.crates.io/kl/aw/klaw |
        jq -sr --arg version "$version" '
            map(select(.name == "klaw" and .vers == $version)) |
            if length == 0 then ""
            elif length == 1 and (.[0].cksum | test("^[0-9a-f]{64}$")) then .[0].cksum
            else error("invalid klaw index checksum") end'); then
        if [[ -n $index_checksum ]]; then break; fi
    else
        index_checksum=''
    fi
    if ((attempt < attempts)); then sleep 10; fi
done
if [[ -z $index_checksum ]]; then
    echo "error: crates.io index has no usable checksum for klaw@$version" >&2
    exit 1
fi
if [[ $index_checksum != "$expected" ]]; then
    echo "error: crates.io checksum for klaw@$version differs from the publisher's archive" >&2
    exit 1
fi

curl --disable --proto '=https' --fail --silent --show-error --max-time 60 --output "$archive" \
    "https://static.crates.io/crates/klaw/$crate.crate"
archive_checksum=$(sha256sum <"$archive")
if [[ ${archive_checksum%% *} != "$index_checksum" ]]; then
    echo "error: crates.io archive for klaw@$version does not match its index checksum" >&2
    exit 1
fi

if ! tar -xzOf "$archive" "$crate/.cargo_vcs_info.json" |
    jq -es --arg commit "$GITHUB_SHA" '
        length == 1 and (.[0].git |
            .sha1 == $commit and ((has("dirty") | not) or .dirty == false))' >/dev/null; then
    echo "error: crates.io archive for klaw@$version has missing, dirty, or mismatched VCS metadata" >&2
    exit 1
fi
printf 'verified klaw@%s (%s)\n' "$version" "$index_checksum"
