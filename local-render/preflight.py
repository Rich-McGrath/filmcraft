"""Offline checks and packaging for FilmCraft's private desktop render panel."""
import argparse
import io
import json
from pathlib import Path
import shutil
import sys
import zipfile


SOURCE = Path(__file__).resolve().parent
PANEL = ("manifest.json", "index.html", "main.js")
WORKERS = ("render.py", "render_pp.py", "temporary_text.py", "preview.py", "worker.txt")


def regular(path):
    return path.is_file() and not path.is_symlink()


def panel_files(folder):
    # The package must never sweep the private project, queue or user media.
    if folder.is_symlink() or any(not regular(folder / name) for name in PANEL):
        raise ValueError("Missing or linked panel source file")
    files = {name: (folder / name).read_bytes() for name in PANEL}
    manifest = json.loads(files["manifest.json"])
    if not isinstance(manifest, dict) or (
        manifest.get("manifestVersion") != 5
        or manifest.get("id") != "local.filmcraft.premiererender"
        or manifest.get("main") != "index.html"
        or manifest.get("host") != {"app": "premierepro", "minVersion": "25.6.0"}
        or manifest.get("requiredPermissions") != {"localFileSystem": "request"}
    ):
        raise ValueError("Unexpected panel identity, host, entry point or permissions")
    version = manifest.get("version", "")
    if not isinstance(version, str) or not version.startswith("1.") or len(version.split(".")) != 3 or not all(
        part.isdecimal() for part in version.split(".")
    ):
        raise ValueError("Panel version is incompatible with the private wake protocol")
    banner = ("FilmCraft Render " + version).encode()
    if banner not in files["main.js"] or banner not in files["index.html"]:
        raise ValueError("Panel display and handshake must match the manifest version")
    return files


def package_bytes(files):
    output = io.BytesIO()
    with zipfile.ZipFile(output, "w") as archive:
        for name in PANEL:
            info = zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0))
            info.create_system = 0
            archive.writestr(info, files[name], compress_type=zipfile.ZIP_DEFLATED)
    return output.getvalue()


def verify_package(package, files):
    with zipfile.ZipFile(package) as archive:
        if sorted(archive.namelist()) != sorted(PANEL):
            raise ValueError("Package must contain exactly the three panel files at its root")
        for name in PANEL:
            entry = archive.getinfo(name)
            if entry.file_size != len(files[name]) or archive.read(entry) != files[name]:
                raise ValueError("Package does not match the staged panel file " + name)


def runtime_issues(root):
    # Only compare the known FilmCraft workers. The project, consent and
    # opt-in marker are presence checks. Never read any of their contents.
    issues = []
    for name in WORKERS:
        path = root / name
        if not regular(path):
            issues.append("Missing or linked worker " + name)
        elif path.read_bytes() != (SOURCE / name).read_bytes():
            issues.append("Worker differs from this checkpoint " + name)
    for name, hint in (
        ("Wave12/FilmCraftRender.prproj", "Check the dedicated Premiere project"),
        ("premiere.ready", "Check whether the private Premiere provider is enabled"),
        ("subtitle-consent.txt", "Check the optional typography configuration file"),
    ):
        if not regular(root / name):
            issues.append(hint + " (" + name + ")")
    for tool in ("ffmpeg", "ffprobe"):
        if not shutil.which(tool):
            issues.append("Missing command on PATH " + tool)
    if sys.platform != "win32" or sys.version_info < (3, 10):
        issues.append("Run the private workers under Windows with Python 3.10 or newer")
    return issues


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runtime", type=Path, help="compare a separate FilmCraft runtime to this checkpoint")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--package", type=Path, help="write a new local .ccx without overwriting any file")
    mode.add_argument("--verify", type=Path, help="verify an existing local .ccx against this checkpoint")
    args = parser.parse_args()
    try:
        files = panel_files(SOURCE / "Wave12" / "Panel")
        if args.runtime:
            issues = runtime_issues(args.runtime)
            if issues:
                for issue in issues:
                    print("FAIL", issue, file=sys.stderr)
                return 1
            print("PASS private worker files and prerequisites")
        if args.package:
            if args.package.suffix.lower() != ".ccx":
                raise ValueError("Choose a new .ccx file")
            data = package_bytes(files)
            verify_package(io.BytesIO(data), files)
            with args.package.open("xb") as output:
                output.write(data)
            print("PASS created new private CCX")
        if args.verify:
            verify_package(args.verify, files)
            print("PASS CCX matches the staged panel")
        print("PASS staged panel checks. Adobe activation and folder access require a live test.")
        return 0
    except (OSError, ValueError, RuntimeError, zipfile.BadZipFile) as error:
        print("FAIL", error, file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
