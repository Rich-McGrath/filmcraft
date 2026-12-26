# Graphics

FilmCraft's graphics work like Premiere's Essential Graphics: a **graphic clip** on a video track
holds **text** and **shape** layers. Text is set by the text engine in `crates/text`
([README](../crates/text/README.md)): bundled OFL fonts plus system fonts, OpenType shaping with
kerning and ligatures, bidi, line breaking, all drawn as vectors in linear light.

## Model

- A graphic clip's project item is an `ItemKind::Graphic { width, height, rate }`: a transparent
  canvas the size of the sequence frame, with unlimited duration. These items are internal and do
  not appear in the Project panel.
- Its **layers** are effect instances `graphic_text` / `graphic_shape` in the clip's effect list,
  in paint order (first = back). They are hidden from the Effects panel. Because they are effect
  instances they save with the project, take keyframes on every animatable property (Source Text
  keyframes hold), appear in Effect Controls and copy with the clip. The Essential Graphics
  panel's number and point properties (Tracking, Leading, Font Size, Position, Opacity…) carry
  the same stopwatch as Effect Controls (`graphics.prop.<id>.stopwatch`, #2358): once a property
  animates, changing it in the panel adds or updates a keyframe at the playhead. Standard effects on a graphic
  clip apply to the composed graphic; Motion and Opacity apply last.
- `filmcraft_project::graphic::eval_layer` evaluates a layer at a time into a `LayerSpec`.
- Projects with graphics need no schema migration: everything is additive (new item kind, new
  effect ids). Builds older than this one refuse such files with a parse error.

### Layer properties

| Group | Properties (parameter ids) |
|---|---|
| Text | `text` (Source Text), `font`, `font_style`, `size` (px), `align` (Left/Center/Right/Justify), `tracking` (1/1000 em), `kerning`, `ligatures`, `leading` (px added to the natural line height), `baseline_shift`, `faux_bold`, `faux_italic`, `caps` (Normal/All Caps/Small Caps), `underline`, `strikethrough`, `box_width` (0 = point text, else paragraph text wrapped at that width), `box_height` (paragraph text: lines that do not fit are not shown; 0 = as tall as the text) |
| Shape | `shape` (Rectangle/Ellipse/Polygon/Path), `size` [w, h], `sides`, `corner_radius` (one radius for all four corners, at most half the shorter side; on the Program monitor, drag one of the four small circles just inside a selected rectangle's corners), `points` (path vertices relative to the layer origin) |
| Appearance | `fill`, `fill_color`; `stroke`, `stroke_color`, `stroke_width`, `stroke_type` (Outer/Center/Inner) and the same for `stroke2`; `background`, `background_color`, `background_opacity`, `background_size` (padding), `background_radius`; `shadow`, `shadow_color`, `shadow_opacity`, `shadow_angle` (135° = down-right), `shadow_distance`, `shadow_size`, `shadow_blur` |
| Transform | `position` (graphic canvas px), `anchor` (layer px), `scale`, `scale_width`, `uniform_scale`, `rotation`, `opacity` |

Point text's origin is its alignment point on the first baseline (the click point of the Type
tool); paragraph text's origin is the top-left corner of its box; a shape's origin is its centre.
Colours are `#rrggbb` (sRGB).

Selecting characters with the Type tool makes Fill colour and both Stroke rows apply only to
those characters. Stroke enablement, colour, width and Outer/Center/Inner placement can each
be overridden independently. Controls show the first selected character's override, inheriting
the corresponding layer value where none is set. `graphics.setCharStyle` accepts `stroke`,
`strokeColor`, `strokeWidth` (0..1000 px), `strokeType` (outer/center/inner or 0/1/2) and the same
properties prefixed `stroke2`; snake_case names are also accepted. Colours are hex strings or
`[r,g,b,a]`. Overrides persist in projects and follow text edits; `clear:true` removes them with
the other character styles. Without a character selection, the controls edit layer values.

With several graphic clips selected, the Properties panel shows the first one, and a layer
property changed there (Font, Font Size, Fill and the rest) is set on the same layer of every
selected graphic clip whose layer at that place is the same kind (text or shape), as one undo
step. The other selected clips on locked tracks keep their values. Character styles of a
Type-tool selection stay on the clip being edited.

### Point text and paragraph text

A text layer is one of two types, as in Premiere Pro (behaviour observed in Premiere Pro 26):

| | Point text | Paragraph text |
|---|---|---|
| Made with the Type tool by | a click | a drag: the dragged rectangle is the box |
| Lines | only where Return was typed | wrap at the box's width; lines below the box's bottom are not shown, and an overflow mark appears on the box |
| Selection box | fits the text | the box, whatever it holds |
| New layer's anchor point | the origin (left end of the first baseline) | the box's top-left corner |
| Dragging a handle | scales the layer about its anchor point: every handle scales both axes alike (Uniform Scale stays on), the font size is untouched | moves that side or corner of the box to the pointer, the opposite side stays; the text re-wraps at the same size and Scale is untouched |

- **Point-text scale.** Dragging a transform handle scales the text about its anchor point.
- **Paragraph box.** The transform box marks overflow when text extends beyond the box. A side
  dragged past its opposite stops at half the font size. When the top or
  left side moves, the layer's origin moves with the corner, so the anchor point is renumbered to
  stay on the same spot of the picture and Position does not change.
- **Anchor point.** Drag it with the Selection tool: the anchor moves, the layer stays (Position
  and Anchor Point change together). It is picked before anything under it: a shape dragged by
  its exact centre moves its anchor, not the shape, and the top-left handle of a new paragraph
  box is reached only after moving the anchor.
- **Several layers.** With the Selection tool, Shift-click adds a layer of the selected graphic
  to the selection or takes it out again, Cmd/Ctrl-click takes it out, and a plain click selects
  only it. Dragging any selected layer moves all of them together, snapping by their combined
  outline, as one undo step (`graphics.moveLayers`); Shift-dragging an unselected layer adds it
  first. Drawing a marquee to select layers is not supported yet. A selected layer that is
  hidden (eye off) stays selected but is not dragged: only shown layers move.
- **Switching type.** Properties ▸ Text ▸ wrench ▸ **Text Properties** ▸ Text Layer Type
  (`graphics.setTextType`). To point text: the wrapped lines become real lines (also those the
  box hid). To paragraph text: the box is fitted to the text. Either way the text stays where it
  is and Position is untouched; only Anchor Point is renumbered. Vertical text is always point
  text.

Known differences from Premiere: the first line of paragraph text sits one font ascent below the
box's top (Premiere places it higher, about one cap height below); Premiere's smallest box and
the box it fits when switching to paragraph text were not measured exactly; Text Properties has
no Hindi Digits option.

## Rendering

`crates/render/src/graphic_clip.rs` rasterises each layer straight to the output transform
(sequence Motion × layer transform), so text stays sharp at any scale or rotation. Fill coverage
comes from the text engine; strokes come from a Euclidean distance transform of that coverage
(outer strokes sit under the fill, centre and inner strokes over it); the shadow is the union of
all parts, spread by Size, offset and blurred. Each layer's raster is cached while it stays the same.
The GPU plan receives one tight image per graphic clip and places it with a translation. The
Timecode and Clip Name effects also draw with the text engine.

## Commands

| Command | Menu / shortcut | Params |
|---|---|---|
| `graphics.newText` | Graphics ▸ New Layer ▸ Text (⌘T) | `text`, `position`, `box` (`[w, h]`: paragraph text in a box, `position` is its top-left corner), `clip` (add to this graphic), `vertical`, `size`, `font`, `fontStyle`, `seconds` (5), `track`, `time` |
| `graphics.newVerticalText` | New Layer ▸ Vertical Text | as `graphics.newText`; characters stack top to bottom, paragraphs are columns right to left |
| `graphics.newRectangle`, `graphics.newEllipse`, `graphics.newPolygon` | New Layer ▸ Rectangle (⌥⌘R), Ellipse (⌥⌘E), Polygon | `position` (the shape's centre), `size`, `clip`, `seconds` (5), `track`, `time`; polygon `sides` (6) |
| `graphics.newFromFile` | New Layer ▸ From file… | `path` — imports the image or video and places it above the clips at the playhead (a separate clip; graphics have no media layers yet) |
| `graphics.newShape` | (agents) | `shape` (rectangle/ellipse/polygon/path), `position` (the shape's centre), `size`, `points`, polygon `sides` (6), `clip` (add to this graphic), `seconds` (5), `track`, `time` |
| `graphics.setTextType` | Text Properties ▸ Text Layer Type | `clip`, `layer`, `type` (`point` / `paragraph`); the text stays where it is |
| `graphics.setText` | typing on the monitor | `clip`, `layer`, `text`, `merge` (coalesce one typing session into one undo step) |
| `graphics.set` | Properties panel | `clip` or `clips` (the same props on that layer of each listed graphic clip, as one undo step; an error on any of them changes none), `layer`, `props` {parameter id or camelCase alias: value; choices by index or name}, `time`, `merge` + `begin` (a drag is one undo step: send `merge: true` on every change and `begin: true` on the first change of each press) |
| `graphics.selectLayer` | layer list / monitor click (Shift-click adds or removes) | `clip`, `layers` |
| `graphics.moveLayers` | dragging selected layers on the Program monitor | `clip`, `layers` (default: the selected layers), `delta` `[dx, dy]` in graphic pixels — one undo step; pinned layers keep following their targets (moved together with its target, a pinned layer moves once, with it) |
| `graphics.deleteLayer`, `graphics.arrangeLayer` | layer list | `clip`, `layer`, `to` (front/back/forward/backward/index) |
| `graphics.align` | Align and Transform | `align` (left/hcenter/right/top/vcenter/bottom), `to` (frame/group/selection), `layers` |
| `graphics.alignFrame.<how>` | Align to Video Frame ▸ Left / Center Horizontally / Right / Top / Center Vertically / Bottom | each selected layer to the frame |
| `graphics.alignGroup.<how>` | Align to Video Frame as Group ▸ … | the selected layers' union to the frame (2+ layers; relative positions kept) |
| `graphics.alignSelection.<how>` | Align to Selection ▸ … | each selected layer to the selection's union (2+ layers) |
| `graphics.distribute` | Align and Transform | `axis` (horizontal/vertical), `space` (equal gaps), `layers` (3+) |
| `graphics.distributeVertically`, `…SpaceVertically`, `…Horizontally`, `…SpaceHorizontally` | Distribute ▸ … | the selected layers (3+): equal centre spacing or equal gaps |
| `graphics.bringToFront`, `graphics.bringForward`, `graphics.sendBackward`, `graphics.sendToBack` | Arrange ▸ … (⇧⌘], ⌘], ⌘[, ⇧⌘[) | `clip`, `layer` |
| `graphics.selectNextGraphic`, `graphics.selectPreviousGraphic` | Select ▸ Select Next / Previous Graphic | selects the next / previous graphic clip in timeline order (moves the playhead onto it) |
| `graphics.selectNextLayer`, `graphics.selectPreviousLayer` | Select ▸ Select Next / Previous Layer (⌥⌘], ⌥⌘[) | cycles the selected layer |
| `graphics.resetAllParameters` | Reset All Parameters | `layers` (default: the selected layers, else all) — appearance, text formatting and transform back to defaults; text, shape and geometry kept |
| `graphics.resetDuration` | Reset Duration | `seconds` (5), limited by the next clip on the track |
| `graphics.list` | (query) | `clip` — layers with names, kinds, text, `textType` (point / paragraph), `box`, `overflow` (the box hides text), `usesEmbeddedFont` (at least one shaped glyph uses a private package face), position, anchor, scale and on-canvas quads |
| `fonts.list` | (query) | `system` (scan system font folders, default true) — families and styles |

Without `clip`, commands use the selected graphic clip, else the topmost graphic clip under the
playhead. Without `layer`, they use the selected layer, else the front one. New graphic clips are
placed at the playhead on the first video track above the clips there that is free for the
duration (a track is added if needed).

## Program monitor

| Tool | On the Program monitor |
|---|---|
| Type (T) | Click empty picture: new point-text layer with a caret. Drag on empty picture: new paragraph-text layer with that box. Click a text layer: caret there. The box of the text being typed into uses the bad tone. Type; ←/→ (⌥ word, ⌘ line), ↑/↓, Home/End, Shift to select, ⌘A, ⌘C/⌘X/⌘V, Return = new line, Backspace/Delete, Esc = stop editing. Drag inside the edited text to select. |
| Selection (V) | Click a layer to select it (box with handles and anchor point; only selected layers have a box, and a layer whose visibility is off has none and cannot be clicked); drag to move; drag the anchor point to move it alone; drag a handle to scale point text about its anchor, resize a paragraph-text box (see *Point text and paragraph text*), or change a shape's Size: the dragged side or corner follows the pointer while the opposite one and the anchor point stay, Scale is untouched, and Shift on a corner keeps the proportions (a path, which has no Size, stretches instead); double-click a text layer to edit it with all its text selected, so typing replaces it; while text is edited, Select All (Cmd/Ctrl+A or Edit ▸ Select All) selects all of that text instead of the timeline clips. |
| Rectangle / Ellipse | Drag to draw a shape layer. |
| Pen (P) | Click to place corner points; click the first point (or Return) to close the path; Esc cancels. |

Moving a layer snaps its edges or centre to the frame edges, the frame centre and the guides
(View ▸ Snap in Program Monitor, on by default; hold ⌘/Ctrl to move freely). See
[monitors.md](monitors.md) for rulers and guides.

Automation ids: `program.layer.<clip>.<layer>.<part>` for the layer's parts, and
`program.textEdit` while editing.

## Properties / Essential Graphics panels

With a graphic clip selected, the Properties panel (and Essential Graphics) shows: **Layers**
(front first; new text / rectangle / ellipse, bring forward / send backward, delete, visibility),
**Align and Transform** (six align buttons, two distribute buttons, position, anchor, scale,
rotation, opacity), **Text** (Source Text field, font family and style, size, paragraph alignment,
tracking, leading, baseline shift, box width and height, faux bold / faux italic / all caps /
small caps / underline / strikethrough, kerning and ligatures; the wrench in the section's header opens **Text
Properties**: Text Layer Type and Ligatures), **Shape**, and **Appearance** (fill, two strokes, background,
shadow). Automation ids: `graphics.layers.<n>`, `graphics.prop.<parameter id>`,
`graphics.align.<how>`, `graphics.distribute.<axis>`, `graphics.sourceText`, `graphics.NewTextLayer`,
`graphics.NewRectangle`, `graphics.NewEllipse`, `graphics.deleteLayer`, `graphics.section.<name>`,
`graphics.textProperties` (the wrench) and form keys `graphics.textProperties.type`,
`.type.point`, `.type.paragraph`, `.ligatures`, `.ok`, `.cancel`.

## Per-character styles

Select characters with the Type tool and change font, style, size, colour, faux bold / italic,
underline, strikethrough, tracking, baseline shift or caps in the Properties panel: the change applies to the
selection only (`graphics.setCharStyle`). Styles are stored on the layer as runs of characters
(`EffectInstance::layer.runs`, character offsets, sorted and non-overlapping) and follow the text
when it is edited (typed characters take the style of the character before them). The text engine
lays the runs out together (`filmcraft_text::layout_rich`): a run can change the font and size,
lines grow to fit the largest run, and each run can have its own fill colour.

| Command | Params |
|---|---|
| `graphics.setCharStyle` | `clip`, `layer`, `start`, `end` (characters; default the whole text), `style` {`font`, `fontStyle`, `size`, `color`, `bold`, `italic`, `underline`, `strikethrough`, `tracking`, `baselineShift`, `caps`}, `clear` (remove styles from the range) |

## Responsive design

**Position (pins).** A layer's edges can be pinned to another layer of the same graphic or to the
video frame (`graphics.pin {layer, to: "frame" | layer index | name | "none", edges}`). Each
pinned edge keeps its distance to the *same* edge of the target, measured when the pin is made:
a box pinned on all four edges to a text layer grows with the text; a shape pinned on two opposite
edges is resized, a text layer only moves. Pins resolve in dependency order (cycles are ignored).
Moving a pinned layer keeps the pin at its new distance. Layers get a stable `uid` for this.

**Time (intro / outro).** `graphics.setResponsiveTime {introFrames, outroFrames}` protects the
first and last part of a graphic: when the clip is trimmed or extended, keyframes inside the intro
keep their timing from the clip start, those inside the outro from the clip end, and the middle is
stretched or squeezed (`graphic_design::remap_time`). Trimming the head keeps the intro playing
from the new start.

*What the remap covers.* Responsive Design – Time remaps the keyframes of the graphic's **layers**
(text, shapes, their appearance and transforms). The clip's **own effects and masks** (Opacity,
Motion, a Gaussian Blur you add to the graphic clip, ...) are not remapped: like on any clip they
use media time, so a keyframe stays at its media time when the graphic is trimmed or extended (a
head trim advances the clip's source-in, so a keyframe at media 4 s sits 3 s from the new start
after a 1 s head trim). To make an animation follow the intro / outro, keyframe the layer (or the
graphic's own layer opacity), not the clip effect.

**Rolls and crawls.** `graphics.setRoll {mode: off | roll | crawlLeft | crawlRight,
startOffScreen, endOffScreen, prerollFrames, easeInFrames, easeOutFrames, postrollFrames}` (the
Roll options of Responsive Design – Time) moves the whole graphic: up for a roll, sideways for a
crawl. *Start Off Screen* starts with the content just outside the frame (below it / right of it /
left of it), otherwise where it was laid out; *End Off Screen* lets it leave completely, otherwise
it stops when its last edge reaches the frame edge. The speed is constant between the preroll and
the postroll, with linear acceleration over Ease In and deceleration over Ease Out
(`graphic_design::roll_progress`). The offset is exact maths on the union of the layers' bounds
(with background padding), at the clip-relative time.

These settings are `TrackItem::graphic` (`GraphicMeta`, schema v12).

## Graphics templates (`.fcgt`)

FilmCraft's equivalent of motion graphics templates is its **own** format: a `.fcgt` file is
documented, versioned JSON (`filmcraft_project::gtemplate`):

| Field | Meaning |
|---|---|
| `format`, `version` | `"filmcraft.graphicsTemplate"`, `1` (newer versions are refused) |
| `id`, `name`, `category`, `description`, `author`, `license`, `tags` | library information |
| `canvas`, `duration` | frame size it was designed for, default clip length (ticks) |
| `layers` | the graphic's layers, exactly as in a project file, each with a `uid` |
| `graphic` | roll / crawl and responsive time |
| `controls` | editable properties: `{id, name, kind: text\|color\|slider\|checkbox\|font\|position, layer: uid, param, min, max}`; `param: "enabled"` is the layer's visibility |
| `resources.fonts` | optional embedded font files (base64) with their licence; registered on install |

Placing a template on a sequence of another size scales and centres its layers (pin distances
scale too). Scale and Scale Width, including their keyframes, use the same fit factor. Layers
with Uniform Scale off therefore keep their authored proportions: a 3840×2160 template placed
on a 1920×1080 sequence scales both axes by 0.5. Keyframe times and interpolation stay unchanged.
Imported layers that omit either scale parameter use its definition default before fitting;
explicit values and keyframes are retained and scaled.

**Editing imported controls.** Use the IDs from `graphics.template.controls` when
several properties share a name. A failed `graphics.template.set` batch rolls back
all changes in that batch. For native MOGRT layers, a six-digit hex color keeps
the current alpha. Supply `#rrggbbaa` to change transparency too.

When native linear motion crosses a clip boundary, FilmCraft samples the curve
at the boundary before removing any keys outside the clip. Text-only recovery
keeps optional empty fields editable if at least one visible field has text.
Generated formatting controls use distinct IDs even if a published field already
uses a name such as `main_size`.

**Installing a .mogrt package.** Install routes these files to a dedicated package reader,
separately from the native JSON reader. This changes the earlier blanket refusal
([FilmCraft #3453](https://github.com/storytold/filmcraft/issues/3453),
[EffectCraft #1542](https://github.com/storytold/effectcraft/issues/1542)).
FilmCraft uses craft-mogrt to read these packages. A malformed or unsafe archive leaves
the library unchanged. Renaming a ZIP archive to `.fcgt` still fails. Export continues
to write only FilmCraft templates.

For a readable package, the library keeps the original bytes under a content digest.
Installing identical bytes twice keeps one copy. Packages with matching display names
and different contents have distinct IDs. Browse uses the package poster, name and
duration. A **Browse only** label means placement is unsupported. The install and list
results expose `partial`, `canApply`, `issues`, `omitted` and `renderMode`. Unknown dimensions or
durations are null. The poster is never used as a timeline frame.

Check `renderMode` before placing a package.

| Value | What happens on placement |
|---|---|
| `native` | FilmCraft draws editable layers. Styling may differ. |
| `premiere` | The configured Premiere Pro renderer supplies a linked movie. |
| `afterEffects` | The configured After Effects renderer supplies a linked movie. |
| `partialGraphic` | Recovered text and supported rectangle layers retain their source stacking order. Other artwork can be missing. |
| `textOnly` | FilmCraft recovers editable text. Some text tracks can preserve motion or shadows. The overall design is incomplete. |
| `browseOnly` | The package stays in the library. It cannot be placed. |

A build without a configured Adobe renderer uses only the native, partial graphic, text-only
and browse-only paths. A poster, a successful control edit or a full playback
frame count alone cannot establish agreement with the original design.

A **Partial** label identifies supported native graphics with limited styling.
Apply or drag to place a graphic, then use Edit or the Properties panel to edit the
native layers. A single unambiguous text control keeps its author ID. Text size and
fill use defaults, fonts may be substituted, and unsupported styling such as strokes
and shadows is omitted. Each placement has its own values. Saving the project carries
the exact original package once per digest, including any metadata it contains.
Removing the installed template does not remove that project copy. A package can be
up to 64 MiB. Project storage is limited to 128 MiB of base64 package data in total.

For After Effects packages, FilmCraft tries to convert the embedded composition
to editable native layers on installation and library discovery. This works
without a mapping file or running EffectCraft. A NativeComposition diagnostic
indicates a supported conversion. Font substitution and styling can change the result.
FilmCraft reads API 2.3 and tries compatible layouts in 1.x and 2.0 through 2.2.
It supports single-style point text, optional Drop Shadow, simple stroked rectangles
and linear keys for position, scale, rotation and opacity. Full-length nested
compositions can use static translation and uniform scale on the same clock.
A linear parent scale can animate a child whose own scale and position are
static. The child's position follows the parent's anchor. Concurrent parent
and child scaling can produce nonlinear motion and is excluded.
Each author control must resolve to a specific composition, layer and property.
Text controls may expose font, size, faux bold and faux italic. A slider may bind
to static rotation or opacity. Distance and softness controls require an
enabled Drop Shadow and an explicit slider range within 0 to 1000.
Partial recovery also accepts supported rectangular artwork in the same
stack as projected text or in an enclosing composition. It excludes
matte sources and rectangles with unsupported animation or effects.

When a typed solid is behind the recovered text, the reader can also
project its stored dimensions, anchor, color and supported uniform Fill
or Tint effects. A single static linear Ramp can be mapped to the native
gradient angle and offset. It spans the layer bounds, so the distance
between the original endpoints can differ. Radial and four-color ramps
are unsupported. Masked solids, unsupported effects and unsafe composites
are skipped. A layer style group alone does not prove that the style is
enabled. The library reports unresolved switches and effects separately.

Partial text recovery can follow uniform Fill and Tint effects through
nested compositions. Intermediate Tint luminance is approximate. Only
an unmixed color with a verified panel path can replace a generated
fill control. A shared published color edits all instances that use that
source. Different color sources on copies of the same text stay independent.
The import card reports the number of traced layers in
`nativeProjection.fillSources` and the number of matched panel targets
in `nativeProjection.fillBindings`.

A single decimal literal on unkeyed leaf opacity or Z rotation can supply
a constant. A disabled literal leaves the stored value intact. No expression
code runs. Partial text recovery also recognizes bounded arithmetic and
linear functions of time on supported channels. Unkeyed opacity and rotation
can use arithmetic on the stored value, a clamped affine function of time
or a five-argument linear time ramp. Text and parent positions can use
two-component linear ramps. Ramp times must map exactly to composition
ticks. A parent fade can scale a static child, or a constant parent can
scale the child's opacity curve. Partial recovery also samples simultaneous
opacity changes.
A hidden text controller may pass through its stored string. For an
unresolved uppercase expression, FilmCraft can expose its own Uppercase
checkbox. It changes the display style and preserves the typed string.
Only a recognized unconditional conversion enables it by default. These
rules produce native keys without executing scripts. Unsupported expressions
can still leave a template in text-only mode. The import card's
`textProjection` field reports which verified text targets have a unique
visible path, multiple supported instances or a skipped projection. For a
hidden controller, recovery can follow multiple direct source-text references
by composition and layer. The reader rejects ambiguous references. For a
shared source, recovery supports up to 16 paths. The import reports
`PartialTextInstances` when only some repeated paths can be placed.
Text, font and size edits through template controls apply across these
instances. Generated fill edits apply to instances without a published color link. A shared size edit preserves the ratio between authored
point sizes. Their transforms stay independent. When an expression
and a matte are missing, a clipped animated duplicate can be omitted
if the other copy fits at every sampled point in the middle half of
the clip. FilmCraft reports this fallback as `PartialTextInstances`. An editable position offset
moves repeated or animated text while preserving its authored keys. A recovered text target can still
lack the original surrounding effects or media.

Position and scale recovery supports a limited grammar for vector
arithmetic, cross-layer references, rectangular text measurements and
constant conditions. For supported single-line point text, FilmCraft
measures glyph outlines in unscaled layer space at import. These metrics
depend on available fonts. The reader also accepts explicit paragraph
bounds when requested. When two repeated masked fields overlap and
a cross-layer width ratio is unresolved, FilmCraft may align the rows
using their ink bounds and estimate a common width. It labels this
fallback `EstimatedSiblingWidth`. When the source text changes, FilmCraft
can shrink the wider line to the narrower line within a factor of two.
Manual point-size changes are kept separate. This estimate does not
reevaluate the entire expression after an edit.

When a parent transform or keyed time-remap expression cannot be evaluated, partial recovery
can retain the authored values and keys. The import reports
`OmittedParentExpression` for this case. Warnings identify known
omitted channels without exposing expression source. Supported clock
formulas can drive scale or position. A pair of separate horizontal and
vertical position tracks can be merged at the union of their key times. Trim boundaries are independent
of opacity edits and exclude the first frame at the out point. The reader
supports signed layer offsets, bounded two-dimensional parent chains,
and bounded time remapping including reversals and freezes. Simple
numeric remap expressions can replace the clock or adjust the source
time by a constant multiplier or offset. Supported remaps include bounded
marker and key lookups, local aliases, conditional expressions and simple
loops. The reader evaluates a limited grammar without executing JavaScript.
Supported scalar and point controller expressions are sampled on import.
A sampled curve does not guarantee that changing the input later will
recalculate every dependent property. Drop Shadow opacity, direction,
distance and softness can retain animation through nested compositions.
Source
visibility must map to a single continuous interval. Native animation
supports separate X and Y scale tracks. Combinations that would shear
the child are rejected. Simultaneous motion is sampled at frame times
and authored key boundaries, up to 512 samples per projected layer. Transform tracks can contain hold segments
and sampled cubic easing. Cubic position paths use an approximate
arc-length table. Time comparisons with two literal alternatives can
create steps in scalar and position channels.

Native text and shape layers support closed cubic masks with add, subtract
and intersect operations, inversion and opacity. Animated paths require
matching vertex counts with linear or hold segments. Mask coordinates currently
assume the source canvas matches the layer bounds. This assumption still
needs validation against a mask-bearing original export. Uniform feather
and signed expansion use layer pixels. Mask opacity, uniform feather and
expansion can change over time. A rectangular matte can be trimmed,
rotated, faded or scaled independently along its two axes. Partial import can project simple
rectangular alpha or inverted alpha track mattes from a solid or a filled
rectangle. Compatible filled rectangles can form an additive matte.
Rectangular groups can retain independent opacity keys, including
inverted plates. Opacity keys use the composition clock and support
holds. When the exact curve cannot be sampled, the reader can preserve
its endpoints with linear interpolation and report `group_linearized`.
In a partial import, repeated text with estimated multi-plate masks
can move with its masks into separate rows when unresolved placement
formulas leave fields overlapping. Authored moving positions remain
unchanged. The `nativeProjection` counts for `estimatedGroups` and
`invertedPlates` refer to layers with approximate mask groups and
individual subtract masks respectively. An opacity change can animate
a mask without moving its vertices.
During partial recovery, stored geometry can approximate a matte whose
effects or expressions are unsupported. When a single approximate rectangular
matte depends on text dimensions, the renderer may expand it to fit the
edited layout. This uses the middle key as a reference and requires at
least half the smaller span to overlap on each axis. This estimate can
still clip lettering or reveal extra content. Check the import warnings before
relying on clipping. The library's `nativeProjection` diagnostics describe
the recovered channels and masks. Counts indicate available data and
cannot establish that motion is visible or that the composition matches.
Directional feather, luma mattes, unsupported matte sources
and arbitrary expressions still need a compatible external renderer.
Unsupported matte sources are omitted from partial text recovery and
the import warns that content outside the matte may be visible. A live project with a previously linked render can play that movie
without the renderer while the file stays available. Changing its controls
requires rendering again.

Full-resolution 4K playback preparation can include stacked native MOGRT
layers. When the entire range contains only unchanged native titles with
no animated parameters, masks, cuts, transitions or rolls, the preview
reuses one composited GPU texture. Changes to the document invalidate it. Unchanged layers share a composed frame in the GPU plan. The cache
retains up to 192 MiB of these frames and up to 384 MiB of layer rasters.
These limits exclude active render jobs and GPU preview textures.

If a legacy composition cannot convert, a **Text only** badge
means FilmCraft can recover visible text fields. Check `placementControls` for
the controls available in Edit. The `issues` list reports `RecoveredTextOnly`
and can include `NativeBlocker:<reason>` for the first conversion problem.

* `RecoveredTextTracks` preserves supported motion and shadows on matched
  root and projected child text layers. Parent and child linear position
  curves combine at the key times of both tracks. Animated position has no
  static position override. Where a published control targets the recovered
  layer, FilmCraft can retain shadow color, opacity and shadow-only controls,
  plus static rotation and layer opacity. It skips incompatible or ambiguous
  bindings and leaves animated transforms intact.
* `RecoveredTypography` recovers face, size and fill when layer placement
  cannot be established. The font must be available locally.
* `ApproximateGroupPosition` means an earlier local confirmation of a single
  point supplied the original control ID and default. Moving it shifts all
  recovered titles by the same amount in template coordinates. A 64-pixel
  move on a UHD template becomes a 32-pixel move on a 1080p sequence.
  Each title keeps its own editable position and animation. This approximation
  cannot establish the original layer or effect binding.
* Other fields use independent titles with native formatting controls.

For a supported point-text expression that fits its own width, the importer
samples 17 uniform scale factors from one quarter to four times the original
ink width. FilmCraft interpolates these factors when editing a single unrotated
line, leaving the animation keys intact. Wider changes and unsupported expressions
keep the imported scale. Measurements use the stored string, which may differ
from the result of a text expression.

Partial imports can also recover solid layers with linear or radial gradients
behind the text, a closed filled Bézier matte and a soft glow behind masked
pixels. A single text animator with a default or full-range selector can supply
an estimated fill. Layer style switches and gradient overlay stops remain
unverified. Check the result
against the original. Matte strokes, gradient alpha, color conversions and
glow falloff can differ. A published color can drive multiple fills and glow
endpoints when they share a verified source. Converted colors without a direct
binding remain sampled at import.

Partial imports can draw linear and radial gradients on closed shape paths.
The gradient stays in layer coordinates while the contour moves. FilmCraft
exposes start color, end color and fill opacity for each recovered gradient.
A six-digit RGB edit preserves the endpoint alpha. Use eight-digit RGBA to
change transparency. The fill opacity slider leaves the stroke alone.

In Essential Graphics, expand a shape to see its gradient controls.
For a shape gradient, **Start point** and **End point** are layer coordinates.
FilmCraft imports static shape gradients with midpoint values of 50%
and up to 64 color and opacity stops combined. When the counts agree,
each **Stop opacity** slider edits the alpha of the corresponding color.
When the counts differ, separate opacity sliders control the fade.
Animated stops and other midpoint values remain unsupported.
**Alpha position** moves the fade along the axis without moving the colors.
The slider range is 0–100 percent. Crossing two transparency stops swaps
their spatial order while preserving each stop's associated opacity.

For newly imported shape paths, FilmCraft keeps layer masks separate from
the path outline. It can apply a single Transform effect with fixed anchor,
position and rotation, equal-axis scale and opacity. Keyed and supported
expression-driven scale and opacity are sampled on the layer clock.
Overlapping fade curves, skew and unequally scaled axes can remain partial.
A single supported Drop Shadow and a layer-local Color Overlay may also
appear. **Overlay color** edits the recovered tint separately from the ramp.
The overlay applies to the recovered raster, so effect ordering can differ.

The default SDR path preview mixes opacity in display space. Explicit
linear blending or a linear working space retains linear compositing.
Custom profiles and the composite of a whole nested group remain approximate.

The reader distinguishes an omitted default ramp from unavailable custom
colors. Where a background palette is available, **Preview missing gradient
colors** can show substitute colors or a white fade for unsupported stops.
Switch it off to omit these fills without hiding the underlying artwork.
Import warnings identify preview fills, estimated opacity and saved contours
used in place of unsupported path expressions. These controls belong to
FilmCraft and leave the original template unchanged.

**Preview shapes without effects** toggles partial contours when a shape's
original effects could not be drawn. These previews stay behind editable
text to keep the lettering readable. Several contours can come from the
same source layer. Check the result for missing repetitions and differences
in strokes, stacking and animation.

Static Grid fills require a verified editing mode, spacing and visible source
area. FilmCraft can edit the anchor, cell size, border and color for supported
grids. Unsupported effects or uncertain clipping can prevent their import.

For animated groups with a recovered width curve and estimated mattes,
FilmCraft checks for two separated rows of repeated text. If each group has a
single consistent on-canvas copy at the middle samples and the smaller row
is detached near the edge, **Center title rows** adjusts those two copies.
This is an estimate based on glyph bounds. Turn it off to see the imported
positions. Edits to position remain relative to the original animation.

When the glow palette is unavailable but the effect and numeric settings are
present, **Use text color for unresolved glow** draws an approximate halo with
the current text fill. Turning this off omits those halos. An unresolved
radius formula can fall back to its stored value. Some closed vector shapes
use recovered path keyframes as their outlines. Unresolved foreground opacity
can prevent a shape from being drawn.

In plain native graphics stacks, the preview planner can skip lower clips
when the upper graphic covers the entire output with fully opaque pixels.
A partial edge, reduced opacity, a transition or a non-normal clip blend
preserves the underlying composition.

A private native build can set `FILMCRAFT_POINT_CACHE` at compile time to the
local FilmCraft renderer data folder. It reads only a bounded point map at
`Installed/<package digest>/points.json` for a matching package. It does not
start an Adobe application. With no matching cache, unresolved points stay
unavailable. The saved native clip carries its own translation parameters.

The native reader accepts a matching full duration, a verified zero-origin
work area or a shorter interval covering the same frames at the same rate.
For exact whole-frame matches between a nominal or decimal rate and its
NTSC equivalent, FilmCraft converts key times with a rational clock.
Otherwise keyframe times stay on the composition clock. A discrepancy that would
change visible frames without a matching work area still blocks conversion.

A library card can report `panelBindings` with counts for `text` and `other`
author targets identified before projection. A null value means no count was
available. These counts can exceed the number of supported editable properties
when a layer cannot be projected. Generated controls and the approximate
group offset do not count as author bindings. Check `placementControls` for
the actual controls on the clip.

For recovered titles, `textTargets` maps a published control ID to its
verified composition ID, source text layer ID and FilmCraft layer UID. This
keeps the same identity when the panel order changes. FilmCraft rejects
ambiguous destinations and keeps ordinary local UIDs when the combined
identifier cannot be represented exactly by a JSON client. An author can
use a hidden text layer as a controller. Recovering that link does not
reproduce the expressions, masks or effects that use its value.

Missing masks, effects, timing or media can change the result significantly.

Other unsupported packages remain **Browse only**. No preview
becomes a timeline clip. A placed graphic plays from the saved layers even
if the package is later removed from the library. Older local mapping files
are ignored. Use `graphics.template.list` to inspect `items` (the full
ordered panel including groups, notes and hidden items) and `controls` (the visible
author properties and defaults). `canApply` determines whether the card can be placed.
Command results include font references and warnings. Import does not install fonts.

For native text, `embeddedFonts` lists validated, plain TTF or OTF faces whose exact
PostScript names the package declares. The reader accepts at most eight font files
and 16 MiB of font data per archive. Restricted, ambiguous and malformed faces are
skipped. Check `issues` for warnings. Apply reports how many private faces loaded
in `privateFontCount`. Global `fontsRegistered` stays zero. The original package
in the project supplies the faces again after reopening. Canvas hit testing, caret placement,
paragraph wrapping, alignment and pinning use the same faces as playback. The system font picker,
other graphics and external rendering hosts do not gain these faces. A reference
without embedded data still needs a separately available font. Ensure you have
the rights to share an original package before sending the project to others.

Built-in templates are original designs made for FilmCraft in code (no image, font or
template files): lower thirds (Slab, Rule, Ticker crawl), titles (Centered, Boxed), end credits
(Roll) and callouts (Pointer, Tag), with the bundled Inter font. Thumbnails are rendered by the
engine at runtime.

| Command | Menu | Params |
|---|---|---|
| `graphics.template.list` | (query) | `query`, `category`, `source` (builtin / user) |
| `graphics.template.apply` | Browse tab: drag or double-click | `template` (id, name or `.fcgt`/`.mogrt` path), `values` {control: value}, `time`, `track` |
| `graphics.template.export` | Graphics ▸ Export As Motion Graphics Template… | `clip`, `name`, `category`, `description`, `controls` [{`layer`, `param`, `name`, `kind`, `min`, `max`}], `path` (default: the user folder), `embedFonts` |
| `file.exportGraphicsTemplate` | File ▸ Export ▸ Motion Graphics Template… | as above |
| `graphics.template.install` | Graphics ▸ Install Motion Graphics Template… | `path` (`.fcgt` or `.mogrt`) |
| `graphics.template.remove` | Browse tab | `template` (user templates) |
| `graphics.template.set` / `graphics.template.controls` | Essential Graphics ▸ Edit | `clip`, `control`, `value` / `values` |
| `graphics.template.thumbnail` | (query) | `template`, `width`, `path` (PNG) |

User templates live in `<data dir>/Graphics Templates/`.

**Essential Graphics panel.** *Browse* lists the built-in and user templates as cards with
engine-rendered thumbnails, a search field and a category filter; click selects, double-click or
Apply places the template at the playhead, dragging a card onto a video track places it there,
Install… picks a `.fcgt` or `.mogrt`, Remove deletes a user template. *Edit* is the graphic editor; for a graphic
made from a template it starts with **Template Properties** (one editor per control). With no layer
selected it shows **Responsive Design – Time** (intro / outro, Roll with its options); with a layer
selected, **Responsive Design – Position** (Pin To and the pinned edges). With characters selected
by the Type tool, the Text section's controls style just those characters. Export As Motion
Graphics Template… opens a dialog (name, category, description and a checklist of properties to
expose); Replace Fonts in Projects… lists the fonts in use (missing ones flagged) and replaces one.
Automation ids: `essentialGraphics.tab.browse|edit`, `gfxTemplates.search`, `gfxTemplates.category`,
`gfxTemplates.item.<id>`, `gfxTemplates.apply|install|remove`, `gfxTemplates.control.<control id>`,
`graphics.roll.*`, `graphics.time.intro|outro`, `graphics.pin.to|left|top|right|bottom`,
`exportTemplate.*`, `replaceFonts.*`. Set the browser search with
`ui.set {"gfxTemplates": {"browser": {"filter": "..."}}}`. Set dialog fields with
`ui.dialog.set` using `"top"` or the dialog ID from `ui.inspect`, with `field` and `value`
or a `fields` list of `{field, value}` entries.
Type-tool selection offsets in `gfxEdit` are character offsets.

## Captions, source graphics and fonts

| Command | Menu | Params |
|---|---|---|
| `graphics.upgradeCaption` | Graphics ▸ Upgrade Caption to Graphic | `captions` (default: the selection, else the one under the playhead): each caption becomes a graphic clip on a video track with the track style (font and font style, size, colour, background, outline, alignment, position); `<i>`/`<b>`/`<u>` become character styles; one undo step |
| `graphics.upgradeToSourceGraphic` | Graphics ▸ Upgrade to Source Graphic | `clip`: the graphic gets its own project item (shown in the Project panel); every clip of that item shares its layers — editing one updates the others in the same undo step (`project.source_graphics`) |
| `file.replaceFonts` | Graphics ▸ Replace Fonts in Projects… | `from` (family or {family, style}), `to`, `toStyle`: graphic layers, character styles, source graphics and caption tracks |
| `graphics.fonts.used` | (query) | fonts in use with counts and whether they are missing |

## Gradient fills

Appearance › Fill Type › Linear Gradient paints the shape or the text with a ramp from Gradient
Start to Gradient End. Stops are blended in linear light. The angle is degrees clockwise on
screen. At 0° the ramp runs left to right across the layer's bounds. **Gradient Position**
slides the whole ramp along that direction as a percentage of its span. Positive values move
the ramp toward Gradient End. The ramp turns with the layer.

`graphics.set` accepts `fill_kind` (`solid` or `linear gradient`), `gradient_start`,
`gradient_end`, `gradient_angle` and `gradient_offset`. A per-character fill colour still paints those characters
as a solid; the rest of the text keeps the ramp. A singular layer transform falls back to the
solid fill colour.

## Native MOGRT previews

Partial imports can animate the edited text with up to four character offset or opacity
animators per layer. Supported selectors use percentage ranges and smoothness.
The default offsets wrap within ASCII uppercase, lowercase and digit ranges.
An alternate range can shift Unicode code points. Short, plain, single-line
text uses the original character advances where possible. Unavailable substitutions
may leave a gap while the original text stays editable. Random order is deterministic in FilmCraft
and can differ from the source. Per-character opacity needs a plain fill and up to 512
characters when the selected opacity varies across the text.

For supported static linear, reflected and radial Gradient Overlay styles, use **Gradient overlay (%)** to
adjust the layer overlay. At zero the underlying fill is visible. FilmCraft estimates
the gradient across the raster bounds. Effects and typography can change these bounds.
Unsupported style settings and animated stop records can leave the overlay absent.

A contour preview can show just the closed path, its fill, stroke and color overlay.
Animation starting before the clip is sampled at its trim boundary. Bounds for
long diagonal paths account for how far each shape extends across a frame.
Stored rectangle positions and opacity can stand in for unavailable expressions.
The grid preview draws the lines alone, with controls for position, cell size,
line width and color. An unresolved blend, effect or controller can change the
result. Partial geometry and color controls supplement the published controls.

Preview preparation can reuse adjacent frames on graphic-only timelines in memory.
Reuse requires unchanged sampled parameters and mask geometry. Clip boundaries,
transitions, rolls, captions and standard effects disable this shortcut.

## Not yet

Mask-with-text, per-layer blend modes, Bézier curves in the pen tool (paths are polygons), media
layers inside graphics, and template controls grouped into folders.
