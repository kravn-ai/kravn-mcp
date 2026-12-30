//! El texto de un PDF. El TS usa `pdf.js`, que junta todo en un solo renglón: acá también, así que se compara por
//! su contenido. Una página escaneada no tiene texto.

use super::extract::MAX_CHARS;
use anyhow::{bail, Result};
use hayro_interpret::font::GlyphRun;
use hayro_interpret::hayro_cmap::{BfString, WritingMode};
use hayro_interpret::hayro_syntax::{LoadPdfError, Pdf};
use hayro_interpret::kurbo::{Affine, BezPath, Point, Rect, Vec2};
use hayro_interpret::{
    interpret_page, BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image,
    ImageDrawProps, InterpreterCache, InterpreterSettings, RenderContent, SoftMask,
};

pub fn to_text(file: &[u8]) -> Result<String> {
    let pdf = match Pdf::new(file.to_vec()) {
        Ok(pdf) => pdf,
        Err(LoadPdfError::Decryption(_)) => bail!("the PDF is protected with a password"),
        Err(_) => bail!("Invalid PDF structure."),
    };
    if pdf.pages().is_empty() {
        bail!("Invalid PDF structure.");
    }
    let cache = InterpreterCache::new();
    let mut found = Found::default();
    for page in pdf.pages().iter() {
        let settings = InterpreterSettings {
            render_content: RenderContent::PAGE,
            ..Default::default()
        };
        let view = Rect::new(0.0, 0.0, 1.0, 1.0);
        let mut context = Context::new(Affine::IDENTITY, view, &cache, pdf.xref(), settings);
        interpret_page(page, &mut context, &mut found);
        found.space();
        found.end = None;
        if found.full() {
            break;
        }
    }
    Ok(found.text)
}

/// Junta las letras en el orden en que se dibujan, y pone los espacios que el PDF no escribe.
#[derive(Default)]
struct Found {
    text: String,
    /// Dónde terminó la última letra, y su tamaño.
    end: Option<(Point, f64)>,
    /// Dónde empezó el último tramo: si se dibuja el relleno y después el borde, llega dos veces.
    start: Option<Point>,
}

impl Found {
    fn full(&self) -> bool {
        self.text.len() > 4 * MAX_CHARS
    }

    fn space(&mut self) {
        if !self.text.is_empty() && !self.text.ends_with(' ') {
            self.text.push(' ');
        }
    }

    fn add(&mut self, text: &str) {
        for c in text.chars() {
            match c {
                c if c.is_whitespace() => self.space(),
                // Las letras unidas en un solo dibujo, para que la palabra se pueda buscar.
                '\u{fb00}' => self.text.push_str("ff"),
                '\u{fb01}' => self.text.push_str("fi"),
                '\u{fb02}' => self.text.push_str("fl"),
                '\u{fb03}' => self.text.push_str("ffi"),
                '\u{fb04}' => self.text.push_str("ffl"),
                c => self.text.push(c),
            }
        }
    }
}

impl Device<'_> for Found {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, '_>, props: DrawProps<'_>, mode: &DrawMode) {
        if self.full() {
            return;
        }
        let vertical = matches!(run.writing_mode(), WritingMode::Vertical);
        let place = |glyph: Affine| props.transform * glyph;
        let start = run
            .glyphs()
            .first()
            .map(|g| place(g.transform()) * Point::ZERO);
        if matches!(mode, DrawMode::Stroke(_)) && start == self.start {
            return;
        }
        self.start = start;
        for glyph in run.glyphs() {
            let to_page = place(glyph.transform());
            let origin = to_page * Point::ZERO;
            // El espacio de una letra mide mil unidades por lado.
            let along = |x, y| (to_page * Point::new(x, y)) - origin;
            let (size, width) = (along(0.0, 1000.0).hypot(), advance(glyph));
            let step = if vertical {
                along(0.0, -1000.0)
            } else {
                along(width, 0.0)
            };
            if let Some((end, last)) = self.end {
                if apart(origin - end, step, size.max(last)) {
                    self.space();
                }
            }
            match glyph.as_unicode() {
                Some(BfString::Char(c)) => self.add(c.encode_utf8(&mut [0; 4])),
                Some(BfString::String(text)) => self.add(&text),
                None => {}
            }
            self.end = Some((origin + step, size));
        }
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'_>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'_>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn draw_image(&mut self, _: Image<'_, '_>, _: ImageDrawProps<'_>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

fn advance(glyph: &hayro_interpret::font::Glyph<'_>) -> f64 {
    use hayro_interpret::font::Glyph;
    let width = match glyph {
        Glyph::Outline(g) => g.advance_width(),
        Glyph::Type3(g) => g.advance_width(),
    };
    width.unwrap_or(0.0).into()
}

/// Si entre una letra y la siguiente hay un espacio o un cambio de renglón. `gap` es lo que las separa y `step` la
/// dirección en que se escribe.
fn apart(gap: Vec2, step: Vec2, size: f64) -> bool {
    let length = step.hypot();
    let direction = if length > 0.0 {
        step / length
    } else {
        Vec2::new(1.0, 0.0)
    };
    // Las proporciones son las de pdf.js.
    let (forward, aside) = (gap.dot(direction), gap.cross(direction).abs());
    forward > size * 0.102 || forward < size * -0.2 || aside > size * 0.5
}
