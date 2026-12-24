# Private render panel 1.1.1

The Wave 13 restore section in README.md describes the older 1.1.0 panel. For Wave 23 and later use FilmCraftRender-1.1.1.ccx and confirm the updated version in the panel heading. The folder grant and private project can stay in place.

The panel lists disposable job folders every half second. A completed job can disappear between the directory listing and the next read. The panel now checks a fresh listing before skipping a retired folder. It can accept the next job during the same poll. A missing input after acceptance still fails the job. A queue access warning clears after the next successful scan. Pause stops new work and leaves the current render to finish.

## Offline staging

Run these commands from the local-render checkout with the worker's Python interpreter and Node on PATH. Choose an unused package name. The packager refuses to replace an existing file.

```powershell
node --check Wave12/Panel/main.js
node Wave12/test-panel.cjs
python -B test_startup.py
python -B test_preflight.py
python -B preflight.py --package FilmCraftRender-1.1.1.ccx
python -B preflight.py --verify FilmCraftRender-1.1.1.ccx
```

The local CCX contains only manifest.json, index.html and main.js at its root. Keep the archive out of source control. Use the optional runtime check from this checkout, passing the same runtime folder configured at build time. For example, in PowerShell with the build environment set, run

```powershell
python -B preflight.py --runtime "$env:FILMCRAFT_AUTO_HOME"
```

The check compares the five FilmCraft worker files with this checkout. It reports missing Python or platform prerequisites, FFmpeg commands, activation marker, private project or typography configuration. It reads no template, grant, project or consent contents. It launches no host and makes no changes to the runtime. A successful check cannot confirm the live panel version, the active sequence, an Adobe license or a valid folder grant.

## Private desktop verification

1. Wait for all render jobs to finish. Preserve the existing project, panel package and configured Wave12 folder. Use the private operator session for installation through the local Adobe installer. Leave unrelated projects untouched.
2. Open the dedicated FilmCraftRender.prproj and select its empty FilmCraftRender sequence. Confirm the panel shows version 1.1.1. If it requests access, use Connect folder and select the Wave12 folder containing the project.
3. Request a fresh text edit in FilmCraft. Confirm the render links, the private sequence is empty again and the panel remains ready through temporary job cleanup. Record any access warning and whether it clears on the next poll.
4. Make a second fresh edit while the host stays open. Confirm a warm connection and a second linked movie. A prior connection marker alone cannot prove the new panel is active.
5. If the folder remains unavailable, check access to Wave12 and reconnect. For a persistent render failure, keep the phase and worker status for diagnosis. Do not clear a sequence containing unexpected clips or remove another process's job folder.

The offline tests use local synthetic values and mocked host calls. Installation and live rendering require separate verification.
