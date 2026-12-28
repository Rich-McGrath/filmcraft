//! Library policy for FilmCraft #3453 and EffectCraft #1542.
//! Only craft-mogrt interprets the package. A poster never replaces a rendered frame.

use std::io::{Cursor, ErrorKind};
use std::sync::Arc;

use craft_mogrt::{Item, Kind, Project, Role, Template, Value as DefaultValue};
use filmcraft_interchange::{NativeGraphic, NativeGraphicInput, NativeLayer, native_graphic};
use filmcraft_project::{gtemplate::GraphicsTemplate, template_packages::package_id};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use image::{ImageFormat, ImageReader, Limits, RgbaImage};
use serde_json::{Value, json};

use super::{LibraryEntry, entry_json, library_changed, thumbnail_dimensions, user_templates_dir};
use crate::{EngineError, Result, Session};

mod fit;
mod identity;
pub(super) mod mapping;
pub(super) mod stage;

const MAX_BYTES: u64 = 64 << 20;

/// Only presentation data lives in the shared library cache. Applying a card
/// rereads and verifies the source bytes before putting them into the project.
#[derive(Debug, Clone)]
pub(super) struct Package {
    poster: Option<Arc<RgbaImage>>,
    author_app: &'static str,
    items: Vec<Value>,
    controls: Vec<Value>,
    fonts: Vec<String>,
    pub(super) embedded_fonts: Vec<String>,
    effects: Vec<String>,
    pub(super) issues: Vec<String>,
    pub(super) warnings: Vec<String>,
    omitted: u32,
    panel_bindings: Option<(usize, usize)>,
    binding_diagnostics: Value,
    text_targets: Value,
    text_projection: Value,
    native_projection: Value,
}

fn item_json(item: &Item) -> Value {
    let mut v = json!({"id":item.id, "name":item.label, "groupId":item.group_id, "index":item.source_index, "hidden":item.hidden});
    let kind = match &item.role {
        Role::Group { member_ids } => {
            v["memberIds"] = json!(member_ids);
            "group"
        }
        Role::Comment(text) => {
            v["text"] = json!(text);
            "comment"
        }
        Role::NativeLayerName(text) => {
            v["text"] = json!(text);
            "layerName"
        }
        Role::Editable { default, font } => {
            if let Some(style) = font {
                v["font"] = json!({"face":style.face,"sizePx":style.size_px,"editableFamily":style.edit_face,"editableSize":style.edit_size,"editableFaux":style.edit_faux});
            }
            match default {
                DefaultValue::Text(s) => {
                    v["default"] = json!(s);
                    "text"
                }
                DefaultValue::Rgba(c) => {
                    v["default"] = json!(c);
                    "color"
                }
                DefaultValue::Pair(xy) => {
                    v["default"] = json!(xy);
                    "position"
                }
                DefaultValue::Checkbox(b) => {
                    v["default"] = json!(b);
                    "checkbox"
                }
                DefaultValue::Slider { value, min, max } => {
                    v["default"] = json!(value);
                    v["min"] = json!(min);
                    v["max"] = json!(max);
                    "slider"
                }
                _ => "unknown",
            }
        }
        _ => "unknown",
    };
    v["kind"] = json!(kind);
    v
}

impl Package {
    pub(super) fn adjust_title(&mut self, t: &mut GraphicsTemplate) {
        if self.issues.iter().any(|v| v == "OmittedParentExpression") && fit::clipped_copies(t).is_some() {
            self.issues.push("PartialTextInstances".into());
            self.warnings.push(
                "A repeated animated text layer with a missing matte stayed clipped. FilmCraft kept the fully visible copy and its original motion.".into(),
            );
        }
        if self.issues.iter().any(|v| v == "OmittedParentExpression")
            && self.issues.iter().any(|v| v == "RecoveredGraphicSubset")
            && fit::projected_rows(t).is_some()
        {
            self.issues.push("EstimatedTextLayout".into());
            self.warnings.push("FilmCraft estimated the placement of separated text groups. Disable Center title rows to see the recovered positions.".into());
        } else if self.issues.iter().any(|v| v == "OmittedParentExpression") && fit::separate_instances(t).is_some() {
            if t.layers.iter().any(|l| l.params.contains_key("fc_fitted_width")) {
                self.issues.push("EstimatedSiblingWidth".into());
                self.warnings.push(
                    "FilmCraft estimated a missing width formula from the other text line. Text edits can refit the wider line within a limited range.".into(),
                );
            }
            self.issues.push("EstimatedTextLayout".into());
            self.warnings.push("Recovered title groups overlap without their expressions. FilmCraft estimated separate rows for readability.".into());
        }
        if self.issues.iter().any(|v| v == "RecoveredTypography") && fit::separate_titles(t).is_some() {
            self.issues.push("EstimatedTextLayout".into());
            self.warnings.push("Overlapping text was fitted into separate rows. Original positions are unavailable.".into());
        }
        if self.issues.iter().any(|v| v == "RecoveredTextOnly")
            && !self.issues.iter().any(|v| matches!(v.as_str(), "StaticTextPlacement" | "RecoveredTextTracks" | "RecoveredTypography"))
            && fit::fit(t, self).is_some()
        {
            self.issues.push("EstimatedTextLayout".into());
            self.warnings.push("Single-line text size, position and fill estimated from the library reference.".into());
        }
    }
    pub(super) fn preview(&self, width: u32) -> Option<(u32, u32, Vec<u8>)> {
        let image = self.poster.as_deref()?;
        let (w, h) = thumbnail_dimensions([image.width(), image.height()], width);
        let rgba = image::imageops::resize(image, w, h, image::imageops::FilterType::Triangle);
        Some((w, h, rgba.into_raw()))
    }

    pub(super) fn json(&self, entry: &LibraryEntry) -> Value {
        let t = &entry.template;
        let duration = (t.duration > Tick::ZERO).then_some(t.duration);
        // Report the actual placement path. The authoring application and
        // the presence of a thumbnail say nothing about native fidelity.
        let render_mode = if entry.browse_only() {
            "browseOnly"
        } else if entry.uses_premiere() {
            "premiere"
        } else if entry.uses_after_effects() {
            "afterEffects"
        } else if self.issues.iter().any(|i| i == "RecoveredGraphicSubset") {
            "partialGraphic"
        } else if entry.text_only() {
            "textOnly"
        } else {
            "native"
        };
        json!({
            "id": t.id, "name": t.name, "category": t.category, "source": "user", "path": entry.path,
            "format": "mogrt", "renderMode": render_mode, "canvas": (!t.canvas.contains(&0)).then_some(t.canvas),
            "duration": duration.map(|d| d.0), "seconds": duration.map(|d| d.seconds()),
            "thumbnail": self.poster.is_some(), "partial": entry.browse_only() || !self.warnings.is_empty() || !self.issues.is_empty() || self.omitted != 0,
            "canApply": !entry.browse_only(), "authorApp": self.author_app, "items": self.items, "controls": self.controls,
            "textTargets": self.text_targets, "textProjection":self.text_projection,"nativeProjection":self.native_projection,
            "panelBindings": self.panel_bindings.map(|(text,other)|json!({"text":text,"other":other})),
            "bindingDiagnostics": self.binding_diagnostics,
            "layers":t.layers.len(), "fonts":self.fonts, "effects":self.effects, "warnings": self.warnings,
            "placementControls":t.controls.iter().map(super::control_json).collect::<Vec<_>>(),
            "issues": self.issues, "omitted": self.omitted, "fontsRegistered": 0, "embeddedFonts": self.embedded_fonts,
        })
    }
}

// Container warnings alone do not rule out a well-formed T2-style graphic.
// Unknown controls, ambiguous projects and incomplete diagnostics still do.
pub(super) fn premiere_candidate(report: &craft_mogrt::ReadReport) -> bool {
    use craft_mogrt::IssueCode as I;
    report.omitted == 0
        && report.issues.iter().all(|i| {
            matches!(
                i.code,
                I::LegacyVersion | I::UnknownMember | I::ExternalFont | I::UnsupportedFont | I::AmbiguousFont | I::MissingPreview | I::LocaleFallback
            )
        })
}

fn recovery_kind(template: &GraphicsTemplate) -> &'static str {
    if template.layers.iter().any(|l| l.effect == filmcraft_project::graphic::SHAPE_LAYER) { "RecoveredGraphicSubset" } else { "RecoveredTextOnly" }
}

fn projection_warnings(projection: &std::collections::HashMap<String, &'static str>, recovered: &mut NativeGraphic, issues: &mut Vec<String>) {
    if projection.values().any(|v| v.starts_with("partial_instances")) {
        issues.push("PartialTextInstances".into());
        recovered.warnings.push("Some repeated text layers could not be placed. Edits apply to the recovered instances.".into());
    }
    if projection.values().any(|v| v.ends_with("without_parent_expression")) {
        issues.push("OmittedParentExpression".into());
        recovered.warnings.push("Some parent expressions are unavailable. Only supported source values and keyframes are used.".into());
    }
}

// T2 supplies one visible text field and one text layer. Match only a
// unique exact default, never a guessed layer label or arbitrary ordering.
fn native(source: &Template, id: &str, duration: Tick, canvas: [u32; 2]) -> Option<NativeGraphic> {
    let Project::Prproj { bytes } = source.project.as_ref()? else { return None };
    let graphic = craft_prproj::read_graphic(bytes).ok()?;
    if graphic.canvas != canvas || graphic.duration.0 != duration.0 {
        return None;
    }
    let layers = graphic.layers.into_iter().map(NativeLayer::try_from).collect::<std::result::Result<Vec<_>, _>>().ok()?;
    let mut result = native_graphic(NativeGraphicInput { id: id.to_owned(), name: source.name.clone(), canvas, duration, layers }).ok()?;
    let fields: Vec<_> = source.items.iter().filter(|item| !item.hidden && matches!(item.role, Role::Editable { .. })).collect();
    if fields.len() != result.template.controls.len() {
        return None;
    }
    // Bind each exposed value once. Component order and display labels are
    // independent of published IDs (T2), so neither can resolve duplicates.
    for control in &mut result.template.controls {
        let layer = result.template.layers.iter().find(|layer| super::layer_uid(layer) == control.layer)?;
        let super::ParamValue::Text(actual) = layer.params.get("text")?.value_at(Tick::ZERO) else { return None };
        let mut candidates = fields.iter().filter(|item| matches!(&item.role,Role::Editable{default:DefaultValue::Text(text),..} if *text==actual));
        let item = candidates.next()?;
        if candidates.next().is_some() {
            return None;
        }
        control.id.clone_from(&item.id);
        control.name.clone_from(&item.label);
    }
    result.template.validate().ok()?;
    Some(result)
}

pub(super) fn read_bytes(s: &Session, path: &str) -> Result<Vec<u8>> {
    s.services.read_file_bounded(path, MAX_BYTES).map_err(|e| EngineError::Other(format!("Cannot read .mogrt ({})", e.kind())))
}

fn published_items(source: &Template, bound_point: Option<(&str, [f64; 2])>) -> (Vec<Value>, Vec<Value>) {
    let mut items = Vec::new();
    let mut controls = Vec::new();
    for item in &source.items {
        let mut value = item_json(item);
        let point = bound_point.filter(|(id, _)| *id == item.id);
        if let Some((_, xy)) = point {
            value["kind"] = json!("position");
            value["default"] = json!(xy);
        }
        if !item.hidden && (point.is_some() || matches!(item.role, Role::Editable { .. })) {
            controls.push(value.clone());
        }
        items.push(value);
    }
    (items, controls)
}

// Strict import stops at the first rejection. Diagnose the panel independently
// so a metadata failure cannot conceal the state of a published binding.
// These ordinals refer to the flat source list and the final editable list,
// respectively. Do not serialize package identifiers, labels, paths or values.
fn binding_diagnostics(
    report: &craft_mogrt::ReadReport,
    template: &GraphicsTemplate,
    issues: &[String],
    bound_point: Option<&str>,
    estimated: &[u32],
) -> Value {
    let Some(blocker) = issues.iter().find_map(|s| s.strip_prefix("NativeBlocker:")) else { return Value::Null };
    if !matches!(blocker, "panel_path" | "control") {
        return Value::Null;
    }
    let items = &report.template.items;
    let paths = craft_mogrt::composition::panel_path_issues(report);
    let path_rows: Vec<_> = paths
        .iter()
        .flatten()
        .map(|x| {
            json!({
                "row": x.row, "sourceIndex": items.get(x.item).map(|i| i.source_index),
                "firstPanel": x.first_strict, "firstStrict": blocker == "panel_path" && x.first_strict,
                "reason": x.reason, "family": x.family, "slot": x.slot, "parameter": x.parameter,
                "partialBound": x.partial_bound, "partialRejection": x.partial_rejection,
            })
        })
        .collect();
    let controls: Vec<_> = items
        .iter()
        .filter_map(|i| {
            if i.hidden || !matches!(i.role, Role::Editable { .. } | Role::Unknown) {
                return None;
            }
            let placed = template.controls.iter().position(|c| c.id == i.id);
            let kind = match &i.role {
                Role::Editable { default, .. } => match default {
                    DefaultValue::Text(_) => "text",
                    DefaultValue::Rgba(_) => "color",
                    DefaultValue::Slider { .. } => "slider",
                    DefaultValue::Checkbox(_) => "checkbox",
                    DefaultValue::Pair(_) => "pair",
                    _ => "other",
                },
                _ => "unknown",
            };
            let recovery = match placed {
                None => "unplaced",
                Some(_) if bound_point == Some(i.id.as_str()) => "publishedPointApproximateGroup",
                Some(_) if estimated.contains(&i.source_index) => "estimatedControl",
                Some(_) => "placed",
            };
            Some(json!({"sourceIndex":i.source_index,"kind":kind,"placementIndex":placed,"recovery":recovery}))
        })
        .collect();
    json!({"schema":1, "legacy":issues.iter().any(|s|s=="LegacyVersion"), "strictBlocker":blocker,
           "unknownControls":report.unknown_controls, "omittedIssues":report.omitted, "panelChecked":paths.is_some(),
           "panelPaths":path_rows,"controls":controls})
}

pub(super) fn load(s: &Session, path: &str) -> Result<(LibraryEntry, Arc<[u8]>)> {
    let bytes: Arc<[u8]> = read_bytes(s, path)?.into();
    let mut report = craft_mogrt::read(bytes.clone(), &Default::default()).map_err(|e| EngineError::Other(format!("Cannot read .mogrt: {e}")))?;
    let source = &report.template;
    let mut issues = Vec::new();
    for issue in &report.issues {
        let code = format!("{:?}", issue.code);
        if !issues.contains(&code) {
            issues.push(code);
        }
    }
    let author_app = match source.kind {
        Kind::AfterEffects => "aefx",
        Kind::Premiere => "ppro",
        _ => "unknown",
    };
    let poster = source.thumbnail_png.as_deref().and_then(poster);
    if poster.is_none() {
        issues.push("PosterUnavailable".into());
    }
    let duration = source.duration.as_ref().and_then(|r| duration((r.numerator, r.denominator))).filter(|d| *d <= Tick::MAX);
    if duration.is_none() {
        issues.push("DurationUnavailable".into());
    }
    let id = package_id(&bytes);
    let canvas = source.frame.as_ref().map(|f| [f.width, f.height]).unwrap_or_default();
    let mapped = match source.kind {
        Kind::Premiere if premiere_candidate(&report) => duration.and_then(|d| native(source, &id, d, canvas)),
        Kind::AfterEffects => duration.and_then(|d| match craft_mogrt::composition::decode_detailed(&report) {
            Ok(comp) => mapping::resolve(source, comp, &id, d, canvas),
            Err(reason) => {
                issues.push(format!("Unsupported{:?}", reason.stage));
                issues.push(format!("NativeBlocker:{}", reason.reason.code()));
                None
            }
        }),
        _ => None,
    };
    // Count author targets before the optional point cache is consulted.
    // A parseable panel path alone does not imply a rendered layer.
    let panel_bindings = (source.kind == Kind::AfterEffects).then(|| craft_mogrt::composition::panel_summary(&report)).flatten();
    let premiere = source.kind == Kind::Premiere
        && mapped.is_none()
        && option_env!("FILMCRAFT_AUTO_HOME")
            .is_some_and(|root| std::path::Path::new(root).join("premiere.ready").is_file() && std::path::Path::new(root).join("render_pp.py").is_file());
    // Native eligibility above must use only the original reader report. Share
    // host-confirmed properties across the library, inspector and live clip.
    let ae_root = option_env!("FILMCRAFT_AUTO_HOME").filter(|_| source.kind == Kind::AfterEffects && mapped.is_none());
    // A private native build can opt into previously verified point metadata.
    // A point cache never enables the renderer or supplies a movie.
    let point_root = ae_root.or(option_env!("FILMCRAFT_POINT_CACHE")).filter(|_| source.kind == Kind::AfterEffects && mapped.is_none());
    let candidates: Vec<_> = source.items.iter().filter(|i| !i.hidden && matches!(i.role, Role::Unknown)).map(|i| i.id.clone()).collect();
    let mut point = None;
    if let Some(root) = point_root
        && stage::augment(&mut report.template, root, &id).is_some()
    {
        if let [candidate] = candidates.as_slice()
            && ae_root.is_none()
        {
            point = Some(candidate.as_str());
        }
        issues.push("AfterEffectsConfirmedPosition".into());
        if report.omitted == 0
            && report.issues.iter().filter(|i| i.code == craft_mogrt::IssueCode::UnknownControl).all(|i| {
                i.item_index
                    .and_then(|n| report.template.items.get(n as usize))
                    .is_some_and(|item| matches!(item.role, Role::Editable { default: DefaultValue::Pair(_), .. }))
            })
        {
            issues.retain(|i| i != "UnknownControl");
        }
    }
    let source = &report.template;
    let live = if premiere || ae_root.is_some() { duration.and_then(|d| mapping::live(source, &id, d, canvas)) } else { None };
    let legacy = report.issues.iter().any(|i| i.code == craft_mogrt::IssueCode::LegacyVersion);
    let mut native_projection = Value::Null;
    let mut handoff = mapping::Handoff::default();
    let mut motion = mapping::motion::Plan::default();
    let mut switches = (Vec::new(), Value::Null);
    let recovered = if (source.kind == Kind::AfterEffects || (source.kind == Kind::Premiere && legacy)) && mapped.is_none() && live.is_none() {
        duration.and_then(|d| {
            if source.kind == Kind::AfterEffects {
                if let Some(v) = craft_mogrt::composition::graphic_tracks_with_switches(&report, mapping::measure_text).and_then(|comp| {
                    // A current export can contain a verified vector ramp even
                    // when strict decoding rejects the shape or its anchor.
                    if !legacy && !comp.layers.iter().any(|l| l.vector_gradient().is_some_and(|(_, _, _, stops)| !stops.is_empty())) {
                        return None;
                    }
                    native_projection = mapping::projection_summary(&comp);
                    handoff.begin(&comp);
                    if legacy {
                        motion = mapping::motion::Plan::new(&report, &comp);
                    }
                    let result = mapping::partial_with_trace(source, comp, craft_mogrt::composition::text_styles(&report), &id, d, canvas, &mut handoff)?;
                    if !legacy && !result.0.template.layers.iter().any(|l| l.params.contains_key("fc_path_stops") && !l.params.contains_key("fc_path_preview"))
                    {
                        return None;
                    }
                    handoff.accept();
                    Some(result)
                }) {
                    issues.push("RecoveredTextTracks".into());
                    return Some((v.0, 0));
                }
                if !legacy {
                    return None;
                }
                if let Some(v) = mapping::styled_text(source, craft_mogrt::composition::text_styles(&report), &id, d, canvas) {
                    issues.push("RecoveredTypography".into());
                    return Some((v.0, 0));
                }
            }
            mapping::titles(source, &id, d, canvas)
        })
    } else {
        None
    };
    let mut text_targets = json!({});
    let mut text_projection = json!({});
    // Preserve strict diagnostics. Only expose a verified native origin in
    // the library after its published identity also binds to the timeline.
    let published = if legacy && point.is_none() && recovered.is_some() { craft_mogrt::composition::published_point(&report) } else { None };
    let mut bound_point = None;
    let mut estimated = Vec::new();
    let (template, warnings) = if let Some(v) = live {
        issues.push(if premiere { "PremiereRender" } else { "AfterEffectsRender" }.into());
        (v.template, v.warnings)
    } else if let Some((mut recovered, placements)) = recovered {
        if let Some(confirmed) = point
            && mapping::bind_text_position(source, confirmed, &mut recovered).is_some()
        {
            issues.push("ApproximateGroupPosition".into());
            recovered.warnings.push("The saved position control moves the recovered text as a group. Its original layer binding is unverified.".into());
        } else if legacy && motion.bind(source, &mut recovered, published, &handoff) {
            bound_point = published;
            issues.push("NativePublishedPoint".into());
            issues.push("NativeTransformBindings".into());
        } else if legacy && let Some(relative) = mapping::bind_title_position(source, &mut recovered, published) {
            if relative {
                issues.push("RelativeTitleOffset".into());
                recovered.warnings.push("Title Position is a relative offset in template pixels. The original absolute position is unavailable.".into());
            } else {
                bound_point = published;
                issues.push("NativePublishedPoint".into());
                issues.push("ApproximateGroupPosition".into());
                recovered.warnings.push("Title Position uses the published point. Movement of the recovered text group is approximate.".into());
            }
        }
        if placements > 0 {
            issues.push("StaticTextPlacement".into());
        }
        if panel_bindings.is_some_and(|(n, _)| n > 0) {
            text_targets = identity::attach(&mut recovered.template, &craft_mogrt::composition::verified_text_targets(&report), &mut handoff);
            if text_targets.as_object().is_some_and(|m| !m.is_empty()) {
                issues.push("VerifiedTextTargets".into());
                let (projection, cases) = craft_mogrt::composition::text_projection_details(&report);
                projection_warnings(&projection, &mut recovered, &mut issues);
                if mapping::case_controls(source, &mut recovered, &cases) {
                    issues.push("NativeCaseControls".into());
                    recovered.warnings.push("Uppercase switches control FilmCraft text directly. Original expression switches remain unverified.".into());
                }
                text_projection = json!(projection);
            }
        }
        if legacy {
            switches = motion.bind_switches(source, &mut recovered.template, &handoff);
        }
        estimated = mapping::estimated_controls(source, &mut recovered.template);
        if !estimated.is_empty() {
            issues.push("EstimatedControlBindings".into());
            recovered
                .warnings
                .push("Some controls use approximate native transforms, case or color passes. Lowercase letters may use a substitute if a display font has only capitals.".into());
        }
        issues.push(recovery_kind(&recovered.template).into());
        (recovered.template, recovered.warnings)
    } else if let Some(mapped) = mapped {
        issues.push("NativeStylesApproximate".into());
        if source.kind == Kind::AfterEffects {
            issues.push("NativeComposition".into());
        }
        (mapped.template, mapped.warnings)
    } else {
        let warning = match source.kind {
            Kind::AfterEffects => "This composition has unsupported layers, timing or controls. Browse only.",
            Kind::Premiere => "The native graphic cannot be mapped safely.",
            _ => "The package authoring format is unsupported.",
        };
        issues.push("PlacementUnsupported".into());
        (GraphicsTemplate { id, name: source.name.clone(), canvas, duration: duration.unwrap_or(Tick::ZERO), ..Default::default() }, vec![warning.into()])
    };
    handoff.finish(&mut native_projection, &template);
    let mut binding_diagnostics = binding_diagnostics(&report, &template, &issues, bound_point.map(|(id, _)| id), &estimated);
    if !binding_diagnostics.is_null() {
        motion.annotate(&mut binding_diagnostics, switches);
    }
    let (items, controls) = published_items(source, bound_point);
    let embedded_fonts: Vec<_> = filmcraft_render::graphic_clip::referenced_faces(source).map(|font| font.postscript_name.clone()).collect();
    let mut warnings = warnings;
    if !embedded_fonts.is_empty() && issues.iter().any(|s| matches!(s.as_str(), "PremiereRender" | "AfterEffectsRender")) {
        warnings.push("Embedded fonts apply only to native text. External rendering requires its own fonts.".into());
    }
    if issues.iter().any(|s| matches!(s.as_str(), "UnsupportedFont" | "AmbiguousFont")) {
        warnings.push("Some font files were rejected. Text may use a substitute.".into());
    }
    let package = Package {
        binding_diagnostics,
        native_projection,
        text_projection,
        panel_bindings,
        text_targets,
        embedded_fonts,
        poster,
        author_app,
        items,
        controls,
        fonts: report.template.fonts,
        effects: report.template.effects,
        issues,
        warnings,
        omitted: report.omitted,
    };
    Ok((LibraryEntry { template, path: Some(path.to_owned()), package: Some(package) }, bytes))
}
fn poster(bytes: &[u8]) -> Option<Arc<RgbaImage>> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(32 << 20);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    Some(Arc::new(image.thumbnail(512, 512).into_rgba8()))
}

fn duration((n, d): (u64, u64)) -> Option<Tick> {
    let ticks = (u128::from(n) * TICKS_PER_SECOND as u128).checked_div(u128::from(d))?;
    i64::try_from(ticks).ok().filter(|ticks| *ticks > 0).map(Tick)
}

pub(super) fn install(s: &mut Session, path: &str) -> Result<Value> {
    let (mut entry, bytes) = load(s, path)?;
    let dir = user_templates_dir(s).ok_or_else(|| EngineError::Other("No data directory for templates".into()))?;
    let destination = dir.join(format!("{}.mogrt", entry.template.id.trim_start_matches("mogrt:"))).to_string_lossy().into_owned();
    if let Some(root) = option_env!("FILMCRAFT_AUTO_HOME")
        && (entry.uses_after_effects() || entry.uses_premiere())
    {
        stage::prepare(root, &entry, bytes.clone()).ok_or_else(|| EngineError::Other("Could not prepare the template for rendering.".into()))?;
    }
    match s.services.write_file_new(&destination, &bytes) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists && s.services.read_file_bounded(&destination, MAX_BYTES).is_ok_and(|b| b == bytes.as_ref()) => {}
        Err(e) => return Err(EngineError::Other(format!("Cannot install .mogrt ({})", e.kind()))),
    }
    #[cfg(windows)]
    if let Some(root) = option_env!("FILMCRAFT_AUTO_HOME")
        && entry.uses_after_effects()
        && stage::discover(root, &entry, bytes.clone()).is_some()
    {
        entry = load(s, &destination)?.0;
    }
    entry.path = Some(destination);
    library_changed(s);
    let status = if entry.browse_only() {
        "Browse only. Timeline placement is unsupported."
    } else if entry.uses_premiere() {
        "Place it on the timeline to render with Premiere Pro."
    } else if entry.uses_after_effects() {
        "Place it on the timeline to render with After Effects."
    } else if entry.text_only() {
        "Text only. Original animation, media and effects are unavailable."
    } else {
        "Editable graphic. Some styles are approximate."
    };
    s.toast(format!("Installed \"{}\". {status}", entry.template.name));
    Ok(entry_json(&entry))
}
