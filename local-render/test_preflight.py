"""Synthetic deployment checks. No host or installed template is opened."""
import contextlib
import io
import json
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import preflight as tool


class Deployment(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir=tool.SOURCE)
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.panel = self.root / "Wave12" / "Panel"
        self.panel.mkdir(parents=True)
        for name in tool.PANEL:
            shutil.copyfile(tool.SOURCE / "Wave12" / "Panel" / name, self.panel / name)

    def test_build_includes_only_panel_files_and_rejects_extra_entries(self):
        (self.panel / "status.log").write_text("private test")
        files = tool.panel_files(self.panel)
        package = io.BytesIO(tool.package_bytes(files))
        tool.verify_package(package, files)
        with zipfile.ZipFile(package, "a") as archive:
            archive.writestr("status.log", "private test")
        with self.assertRaises(ValueError):
            tool.verify_package(package, files)

    def test_stale_archive(self):
        files = tool.panel_files(self.panel)
        package = io.BytesIO(tool.package_bytes(files))
        files["main.js"] += b" "
        with self.assertRaises(ValueError):
            tool.verify_package(package, files)

    def test_version_and_permissions(self):
        path = self.panel / "manifest.json"
        manifest = json.loads(path.read_bytes())
        for override in ({"version": "1.9.9"}, {"requiredPermissions": {"localFileSystem": "fullAccess"}}):
            path.write_text(json.dumps({**manifest, **override}))
            with self.assertRaises(ValueError):
                tool.panel_files(self.panel)

    def test_never_overwrite_an_existing_package(self):
        path = self.root / "test.ccx"
        path.write_bytes(b"preserve")
        with patch.object(tool.sys, "argv", ["preflight", "--package", str(path)]), contextlib.redirect_stderr(io.StringIO()):
            self.assertNotEqual(tool.main(), 0)
        self.assertEqual(path.read_bytes(), b"preserve")

    def test_report_all_runtime_failures_without_writing(self):
        for name in tool.WORKERS:
            shutil.copyfile(tool.SOURCE / name, self.root / name)
        for name in ("Wave12/FilmCraftRender.prproj", "premiere.ready", "subtitle-consent.txt"):
            (self.root / name).touch()
        with patch.object(tool.sys, "platform", "win32"), patch.object(tool.shutil, "which", return_value="mock"):
            self.assertEqual(tool.runtime_issues(self.root), [])
            (self.root / "render.py").write_text("outdated")
            (self.root / "premiere.ready").unlink()
            with patch.object(tool.shutil, "which", return_value=None):
                errors = "\n".join(tool.runtime_issues(self.root))
            for name in ("render.py", "premiere.ready", "ffmpeg", "ffprobe"):
                self.assertIn(name, errors)
            self.assertFalse((self.root / "premiere.ready").exists())
            self.assertEqual((self.root / "render.py").read_text(), "outdated")


if __name__ == "__main__":
    unittest.main()
