# Local FilmCraft render checkpoint

This local-only snapshot pairs the FilmCraft code at 31d9ff42968bd3ada6738bfff1105482dba6cb58 with craft-libs branch mogrt/wave11-reader at c164477e49d636b4f1234f628e0ad60034856562. Keep this checkpoint separate from upstream review branches. The private integrations and test harnesses are local tools.

## Restore the runtime

- Copy this directory into a separate runtime folder, preserving the Wave12 subdirectory. Keep the existing Installed, Movies and Preview directories with saved projects. This source snapshot excludes media, caches, private project files, templates, activation flags, consent data and binaries.
- Use the paired craft-libs checkout and the original local dependency configuration. For a new Windows build set FILMCRAFT_AUTO_HOME to the absolute runtime folder and FILMCRAFT_RENDER_PYTHON to the Python executable before building the filmcraft package. The workers require ffmpeg and ffprobe on PATH. The original test executable was named FilmCraft13.exe.
- The After Effects worker expects the local 2027 executable and a private subtitle-consent.txt in the runtime folder. Keep the existing file for this installation. On a fresh installation an empty file leaves the optional case correction off.
- For Premiere the three files in Wave12/Panel go at the root of a ZIP archive named FilmCraftRender.ccx. Install it with Adobe's installer. The Wave 13 panel version is 1.1.0. Use the original private Wave12/FilmCraftRender.prproj or create an empty 1920 by 1080 square-pixel 30 fps project there with the sequence FilmCraftRender.
- Open the dedicated project and connect the FilmCraft Render panel to the Wave12 folder. Enable the provider with a premiere.ready marker in the runtime folder. Provision the folder through Connect folder once and leave the panel visible when exiting Premiere. FilmCraft restores the project and panel on demand on this installation. Use only trusted inputs. The worker applies single-run text edits to disposable package copies. The originals stay intact.

## Wave 13 automatic startup

The Windows worker uses the fixed Premiere 2027 installation and dedicated Wave12 project only. A new job asks the panel to acknowledge the current folder and active private sequence. If there is no acknowledgment, a launch lock serializes opening the dedicated project. No timeline metadata selects an executable or launch argument. The panel stores the UXP persistent folder token in its private storage. An expired grant or disabled panel can require reconnecting. No tokens or Adobe installations are part of this snapshot.

After Effects continues to use a separate noninteractive process for each fresh render. Both providers validate cached media before deciding to start an Adobe application. The auto13.py harness uses isolated profiles to exercise cold launch, warm reuse and cache hits through FilmCraft. It needs private installed templates and the locally configured build.

## Evidence

Only original T2 and Style11 examples were used for format development. The temporary text writer uses the single-run string pointer and length, record size and binary object reference length observed in these examples. The bundled titles were private compatibility inputs only. Panel APIs are documented in Adobe's public [Premiere UXP reference](https://developer.adobe.com/premiere/uxp/).

The previous Wave 12 build passed 60 edited playbacks with 8,709 frames shown, zero dropped, and 101 text fields read back after reopening. Multiple fields were tested together. This does not establish pixel equality to an independent reference. The local reports, including per-title results and project links, remain in the runtime Wave12 folder.

Run the simulated panel tests with node Wave12/test-panel.cjs. The Python checks check12.py, check12png.py and test_temporary.py use the private original fixtures in a sibling outputs directory. Other scripts capture the specific desktop verification workflow, requiring its private inventory and profiles. Keep that workflow separate from a live editing session.
