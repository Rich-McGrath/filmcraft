# Local FilmCraft render checkpoint

This local-only snapshot pairs the FilmCraft code at b9dba8f1c1a2745a0366676d9b0231fb65c743a8 with craft-libs branch mogrt/wave11-reader at c164477e49d636b4f1234f628e0ad60034856562. Keep this checkpoint separate from upstream review branches. The private integrations and test harnesses are local tools.

## Restore the runtime

- Copy this directory into a separate runtime folder, preserving the Wave12 subdirectory. Keep the existing Installed, Movies and Preview directories with saved projects. This source snapshot excludes media, caches, private project files, templates, activation flags, consent data and binaries.
- Use the paired craft-libs checkout and the original local dependency configuration. For a new Windows build set FILMCRAFT_AUTO_HOME to the absolute runtime folder and FILMCRAFT_RENDER_PYTHON to the Python executable before building the filmcraft package. The workers require ffmpeg and ffprobe on PATH. The original test executable was named FilmCraft12.exe.
- The After Effects worker expects the local 2027 executable and a private subtitle-consent.txt in the runtime folder. Keep the existing file for this installation. On a fresh installation an empty file leaves the optional case correction off.
- For Premiere the three files in Wave12/Panel go at the root of a ZIP archive named FilmCraftRender.ccx. Install it with Adobe's installer. The tested panel version is 1.0.7. Use the original private Wave12/FilmCraftRender.prproj or create an empty 1920 by 1080 square-pixel 30 fps project there with the sequence FilmCraftRender.
- Open the dedicated project and connect the FilmCraft Render panel to the Wave12 folder. Enable the provider with a premiere.ready marker in the runtime folder. The panel must stay open for new renders. Use only trusted inputs. The worker applies single-run text edits to disposable package copies. The originals stay intact.

## Evidence

Only original T2 and Style11 examples were used for format development. The temporary text writer uses the single-run string pointer and length, record size and binary object reference length observed in these examples. The bundled titles were private compatibility inputs only. Panel APIs are documented in Adobe's public [Premiere UXP reference](https://developer.adobe.com/premiere/uxp/).

The installed build passed 60 edited playbacks with 8,709 frames shown, zero dropped, and 101 text fields read back after reopening. Multiple fields were tested together. This does not establish pixel equality to an independent reference. The local reports, including per-title results and project links, remain in the runtime Wave12 folder.

Run the simulated panel tests with node Wave12/test-panel.cjs. The Python checks check12.py, check12png.py and test_temporary.py use the private original fixtures in a sibling outputs directory. Other scripts capture the specific desktop verification workflow, requiring its private inventory and profiles. Keep that workflow separate from a live editing session.
