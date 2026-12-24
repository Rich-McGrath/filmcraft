# Native text and rectangles in imported graphics

The native path expands the earlier scope of [EffectCraft issue 1542](https://github.com/storytold/effectcraft/issues/1542), which deferred Premiere-authored graphics. T2 is a user-directed original graphic made in a blank project. It establishes a single graphic with text and a solid rectangle. Install the package in Essential Graphics and drag the supported card to the timeline. The Edit tab opens for the new clip.

## Mapping boundary

The package reader supplies the compressed project in `Project::Prproj`. FilmCraft passes that payload to `craft_prproj::read_graphic` and compares the returned canvas and duration with the package metadata. If they differ, the package stays in Browse with placement disabled. No XML, archive or binary component parsing belongs in FilmCraft.

Pass the package's revision-specific ID and display name plus the returned canvas, duration and front-first layers to `filmcraft_interchange::native_graphic`. Each layer carries its label, pixel position, scale percentage and text or rectangle content. Reject unknown content. The mapper builds a validated `GraphicsTemplate` in paint order. Its `instantiate` method fits the destination sequence and clones editable parameters for each placement. The engine uses `graphics.template.apply` and its undo boundary. On placement, the project stores the original package once by content hash. Removing the library copy leaves the placed clips intact.

The Properties panel can edit both resulting layer types. Only text gets a template text control. A hidden layer label never becomes a control. Preserve source text including whitespace. Carry the referenced face without activating or installing a font.

## Fidelity and verification

Show every mapping warning alongside the package report in the UI, CLI and automation results. Text uses a white fill and a 100 px size, as observed in T2. Other styles, missing fonts, layout and rasterization may differ. A solid rectangle carries editable pre-scale dimensions, scale and fill. Additional appearance, strokes, shadows, animation, arbitrary paths and other effects are outside this tested subset. Report a failed conversion instead of producing an empty graphic or treating preview media as a render.

The focused mapping test exercises layer order, placement on a different canvas, editable control binding and independent edits. The local T2 package remains outside version control.

## Premiere project imports

The interchange importer consumes the static layer values that `craft-prproj`
retains on individual graphic clips. Each successful placement gets editable
layers. Its `prproj:` identifier names a local source item only and does not
identify an installed template. If just the text survives, the importer creates
a centred plain title and warns about lost layout and animation. An empty
placeholder stays empty. A clip label never substitutes for source text.

The evidence is the original T2 package's own nested project. No paired project
with edited template instances was available. External package associations and
After Effects control overrides remain unverified.
