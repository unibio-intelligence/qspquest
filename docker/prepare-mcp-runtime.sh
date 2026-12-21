#!/bin/sh
# Assemble the native files and package inventory for the MCP runtime.
set -eu
root=/runtime
profile=$1
parent=$2
app=/usr/local/bin/qspquest-mcp
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
ledger="$work/packages"
install -d "$root"
printf '%s\n' base-files base-passwd ca-certificates libc-bin tzdata > "$ledger"

copy_path() {
    cp -a --parents "$1" "$root"
}

copy_library() {
    canonical=$(readlink -f "$1")
    test -f "$canonical"
    copy_path "$canonical"
    if [ "$1" != "$canonical" ] && [ -L "$1" ] && [ "$(dirname "$1")" = "$(dirname "$canonical")" ]; then
        copy_path "$1"
    elif [ "$1" != "$canonical" ] && [ -L "$1" ]; then
        resolved_parent=$(readlink -f "$(dirname "$1")")
        reference="$resolved_parent/$(basename "$1")"
        if [ -L "$reference" ]; then copy_path "$reference"; fi
    fi
    owners=$(dpkg-query -S -- "$canonical" 2>/dev/null || dpkg-query -S -- "${canonical#/usr}" 2>/dev/null)
    printf '%s\n' "$owners" | sed 's/: \/.*//' >> "$ledger"
}

# Retain the original library path aliases for the kernel interpreter and loader.
for alias in /lib /lib32 /lib64 /libx32; do
    if [ -L "$alias" ]; then copy_path "$alias"; fi
done
native=$(ldd "$app")
if printf '%s\n' "$native" | grep -q 'not found'; then
    printf '%s\n' 'The MCP executable has unresolved native dependencies.' >&2
    exit 1
fi
printf '%s\n' "$native" | awk '$2 == "=>" && $3 ~ /^\// {print $3} $1 ~ /^\// {print $1}' > "$work/native-paths"
while IFS= read -r path; do copy_library "$path"; done < "$work/native-paths"
for path in /usr/lib/*-linux-gnu/libnss_files.so.2 /usr/lib/*-linux-gnu/libnss_dns.so.2 /usr/lib/*-linux-gnu/libresolv.so.2; do
    if [ -f "$path" ]; then copy_library "$path"; fi
done

for path in "$app" /opt/qspquest /etc/passwd /etc/group /etc/nsswitch.conf /etc/os-release \
            /usr/lib/os-release /etc/debian_version /etc/ssl/certs /usr/share/ca-certificates \
            /etc/localtime /usr/share/zoneinfo /usr/lib/locale/C.utf8 /home/qspquest; do
    copy_path "$path"
done
for path in /etc/services /etc/protocols; do
    if [ -f "$path" ]; then
        copy_path "$path"
        dpkg-query -S -- "$path" | sed 's/: \/.*//' >> "$ledger"
    fi
done
install -d -m 1777 "$root/tmp"
install -d "$root/var/lib/dpkg"
sort -u "$ledger" -o "$ledger"
while IFS= read -r pkg; do
    dpkg-query -s "$pkg"
    printf '\n'
    copy_path "/usr/share/doc/${pkg%%:*}/copyright"
done < "$ledger" > "$root/var/lib/dpkg/status"

# Regenerate the runtime inventory for the physically retained package set.
test ! -e "$root/opt/qspquest/inventories/runtime"
DPKG_ADMINDIR="$root/var/lib/dpkg" sh /tmp/inventory.sh \
    "$root/opt/qspquest/inventories/runtime" "$profile" "$parent"
sha256sum "$app" > "$root/opt/qspquest/inventories/runtime/executable.sha256"
