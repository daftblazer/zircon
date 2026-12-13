"""Writes a minimal OCI image archive (what `podman save --format oci-archive` makes) carrying the
labels Zircon reads from a system image, without needing podman or root:

    python3 -I scripts/make-oci-archive.py OUT.ociarchive ID VERSION [ARCH]

ARCH is the OCI name (`amd64`, `arm64`); default: this machine's. The one layer is a small tar
holding a file; the archive is only used to test staging and checking system updates.
"""

import hashlib
import io
import json
import platform
import sys
import tarfile


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def add(tar: tarfile.TarFile, path: str, data: bytes) -> None:
    info = tarfile.TarInfo(path)
    info.size = len(data)
    info.mode = 0o644
    tar.addfile(info, io.BytesIO(data))


def main() -> None:
    out, ident, version = sys.argv[1:4]
    arch = sys.argv[4] if len(sys.argv) > 4 else {"x86_64": "amd64", "aarch64": "arm64"}[platform.machine()]
    layer_buf = io.BytesIO()
    with tarfile.open(fileobj=layer_buf, mode="w") as layer:
        add(layer, "hello", b"the new system\n")
    layer_data = layer_buf.getvalue()
    config = json.dumps(
        {
            "architecture": arch,
            "os": "linux",
            "config": {
                "Labels": {
                    "zircon.system.id": ident,
                    "org.opencontainers.image.version": version,
                }
            },
        }
    ).encode()
    manifest = json.dumps(
        {
            "schemaVersion": 2,
            "config": {"digest": "sha256:" + sha(config)},
            "layers": [{"digest": "sha256:" + sha(layer_data)}],
        }
    ).encode()
    index = json.dumps(
        {"schemaVersion": 2, "manifests": [{"digest": "sha256:" + sha(manifest)}]}
    ).encode()
    with tarfile.open(out, "w") as tar:
        add(tar, "oci-layout", b'{"imageLayoutVersion":"1.0.0"}')
        for blob in (layer_data, config, manifest):
            add(tar, "blobs/sha256/" + sha(blob), blob)
        add(tar, "index.json", index)


main()
