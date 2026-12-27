//! Resolve recovered matte fragments at their own paint pass. Keep ordinary
//! layers in paint order until a complete replacement actually exists.
use super::{EffectInstance, LayerContent, LayerSpec, bands, nested};
use filmcraft_project::ParamValue;
use std::sync::LazyLock;
pub(super) fn legacy() -> bool {
    static LEGACY: LazyLock<bool> = LazyLock::new(|| std::env::var_os("FILMCRAFT_LEGACY_COMPOSITE").as_deref() == Some(std::ffi::OsStr::new("1")));
    *LEGACY
}
#[derive(PartialEq, Copy, Clone)]
enum Key<'a> {
    Pass(u32),
    Swatch(&'a str),
}

pub(super) struct Collector<'a> {
    layout: Option<bands::Layout>,
    old: bool,
    count: usize,
    glyphs: Vec<usize>,
    strips: Vec<(Key<'a>, nested::Input)>,
    carriers: Vec<(usize, Key<'a>)>,
}

impl<'a> Collector<'a> {
    pub(super) fn new(effects: &[EffectInstance], layout: Option<bands::Layout>) -> Self {
        let old = layout.is_some() && (legacy() || !effects.iter().any(|e| e.params.contains_key("fc_glyph_pass")));
        Self { layout, old, count: 0, glyphs: vec![], strips: vec![], carriers: vec![] }
    }
    fn key(&self, e: &'a EffectInstance, swatch: &str) -> Option<Key<'a>> {
        if self.old {
            let ParamValue::Text(v) = &e.params.get(swatch)?.value else { return None };
            Some(Key::Swatch(v))
        } else {
            let ParamValue::Choice(v) = e.params.get("fc_glyph_pass")?.value else { return None };
            Some(Key::Pass(v))
        }
    }
    pub(super) fn collect(&mut self, e: &'a EffectInstance, spec: &LayerSpec, item: nested::Input, band: bool) -> Option<nested::Input> {
        let Some(layout) = self.layout else { return Some(item) };
        if band {
            self.strips.push((self.key(e, "fc_band_link")?, item));
            return None;
        }
        if e.params.contains_key("fc_text_instance") && matches!(spec.content, LayerContent::Text(_)) {
            self.glyphs.push(self.count);
        }
        if (!self.old || layout.refit)
            && bands::old_carrier(e, spec)
            && let Some(k) = self.key(e, "fc_fill_link")
        {
            self.carriers.push((self.count, k));
        }
        self.count += 1;
        Some(item)
    }
    pub(super) fn apply(self, rasters: &mut Vec<nested::Input>, w: usize, h: usize) {
        let Some(layout) = self.layout else { return };
        let Some(&start) = self.glyphs.first() else { return };
        let n = self.glyphs.len();
        if self.strips.is_empty() || self.glyphs.last() != Some(&(start + n - 1)) {
            return;
        }
        let range = start..start + n;
        let text = nested::compose(rasters[range.clone()].to_vec(), w, h);
        let mut active = Vec::new();
        let replacement = if self.old {
            let (keys, inputs): (Vec<_>, Vec<_>) = self.strips.into_iter().unzip();
            active = keys;
            bands::legacy_knockout(&text, &nested::compose(inputs, w, h), w, h)
        } else {
            let mut parts = Vec::new();
            for run in self.strips.chunk_by(|a, b| a.0 == b.0) {
                let Key::Pass(id) = run[0].0 else { return };
                for r in nested::compose(run.iter().map(|v| v.1.clone()).collect(), w, h) {
                    if r.img.px.as_chunks::<4>().0.iter().any(|p| p[3] > 0.) {
                        active.push(Key::Pass(id));
                        parts.push((id as usize, r));
                    }
                }
            }
            let mut extensions = Vec::new();
            if !layout.refit {
                for &(i, k) in &self.carriers {
                    if let Key::Pass(id) = k
                        && active.contains(&k)
                    {
                        for r in nested::compose(vec![rasters[i].clone()], w, h) {
                            extensions.push((id as usize, r));
                        }
                    }
                }
            }
            bands::knockout(&text, &parts, &extensions, w, h)
        };
        if let Some(r) = replacement {
            rasters.splice(range, [(Vec::new(), r)]);
            for (i, k) in self.carriers.into_iter().rev() {
                if active.contains(&k) {
                    rasters.remove(if i < start { i } else { i + 1 - n });
                }
            }
        }
    }
}
