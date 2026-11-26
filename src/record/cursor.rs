//! Puntero del escritorio. DXGI Desktop Duplication entrega la imagen sin el cursor (lo compone el
//! hardware), así que acá se dibuja a mano sobre la zona que ocupa, en la CPU y solo ese rectángulo.

/// Forma del cursor tal como la entrega DXGI.
#[derive(Clone, Debug)]
pub struct Shape {
    /// Tipo de DXGI: 1 monocromo, 2 color, 4 color enmascarado.
    pub kind: u32,
    pub width: u32,
    /// Alto real del cursor. En monocromo `data` trae la máscara AND y después la XOR, cada una de
    /// `height` filas.
    pub height: u32,
    /// Bytes por fila de `data`.
    pub pitch: u32,
    pub data: Vec<u8>,
}

pub const MONOCHROME: u32 = 1;
pub const COLOR: u32 = 2;
pub const MASKED_COLOR: u32 = 4;

/// Rectángulo en píxeles (origen arriba a la izquierda).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    fn right(self) -> i32 {
        self.x + self.w as i32
    }

    fn bottom(self) -> i32 {
        self.y + self.h as i32
    }

    /// Parte que cae dentro de una imagen de `w` x `h`.
    pub fn clip(self, w: u32, h: u32) -> Option<Self> {
        let (l, t) = (self.x.max(0), self.y.max(0));
        let (r, b) = (self.right().min(w as i32), self.bottom().min(h as i32));
        (r > l && b > t).then(|| Self { x: l, y: t, w: (r - l) as u32, h: (b - t) as u32 })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Cursor {
    pub visible: bool,
    pub position: (i32, i32),
    pub shape: Option<Shape>,
}

impl Cursor {
    /// Zona de la textura *sin rotar* que ocupa el cursor. `quarter` es la rotación que aplica el
    /// procesador de video (0 = nada, 1 = 90°, 2 = 180°, 3 = 270°) y `source` el tamaño de la textura.
    pub fn rect(&self, quarter: u8, source: (u32, u32)) -> Option<Rect> {
        let s = self.shape.as_ref()?;
        if !self.visible || s.width == 0 || s.height == 0 {
            return None;
        }
        let (x, y) = (self.position.0, self.position.1);
        let (w, h) = (s.width as i32, s.height as i32);
        let (sw, sh) = (source.0 as i32, source.1 as i32);
        Some(match quarter {
            // La imagen sin rotar se gira 90° a la derecha para mostrarse: se deshace el giro.
            1 => Rect { x: y, y: sh - x - w, w: h as u32, h: w as u32 },
            2 => Rect { x: sw - x - w, y: sh - y - h, w: w as u32, h: h as u32 },
            3 => Rect { x: sw - y - h, y: x, w: h as u32, h: w as u32 },
            _ => Rect { x, y, w: w as u32, h: h as u32 },
        })
    }
}

/// Dibuja `shape` sobre `base` (la parte recortada de la imagen; `pitch` bytes por fila).
/// `bbox` es el rectángulo completo del cursor en la textura y `inter` la parte copiada.
pub fn composite(shape: &Shape, bbox: Rect, inter: Rect, quarter: u8, base: &mut [u8], pitch: usize) {
    let (w, h) = (shape.width as i32, shape.height as i32);
    for dy in 0..h {
        for dx in 0..w {
            // Posición de ese píxel dentro de la textura sin rotar.
            let (bx, by) = match quarter {
                1 => (dy, w - 1 - dx),
                2 => (w - 1 - dx, h - 1 - dy),
                3 => (h - 1 - dy, dx),
                _ => (dx, dy),
            };
            let (x, y) = (bbox.x + bx, bbox.y + by);
            if x < inter.x || y < inter.y || x >= inter.right() || y >= inter.bottom() {
                continue;
            }
            let (ox, oy) = ((x - inter.x) as usize, (y - inter.y) as usize);
            let i = oy * pitch + ox * 4;
            if i + 4 > base.len() {
                continue;
            }
            let bg = u32::from_le_bytes([base[i], base[i + 1], base[i + 2], base[i + 3]]);
            let out = if shape.kind == MONOCHROME {
                mono(shape, dx, dy, bg)
            } else if shape.kind == MASKED_COLOR {
                masked(shape, dx, dy, bg)
            } else {
                debug_assert!(shape.kind == COLOR, "tipo de cursor inesperado: {}", shape.kind);
                color(shape, dx, dy, bg)
            };
            base[i..i + 4].copy_from_slice(&out.to_le_bytes());
        }
    }
}

/// Monocromo: `(fondo & AND) ^ XOR`, con las dos máscaras de 1 bpp una debajo de la otra.
fn mono(shape: &Shape, x: i32, y: i32, bg: u32) -> u32 {
    let pitch = shape.pitch as usize;
    let row = y as usize;
    let col = x as usize / 8;
    let bit = 0x80u8 >> (x as u32 % 8);
    let at = |r: usize| shape.data.get(r * pitch + col).is_some_and(|b| b & bit != 0);
    let and = at(row);
    let xor = at(row + shape.height as usize);
    let and_mask = if and { 0xFFFF_FFFF } else { 0xFF00_0000 };
    let xor_mask = if xor { 0x00FF_FFFF } else { 0 };
    ((bg & and_mask) ^ xor_mask) | 0xFF00_0000
}

/// Color enmascarado: alfa 0 reemplaza el píxel, alfa 255 lo invierte con XOR.
fn masked(shape: &Shape, x: i32, y: i32, bg: u32) -> u32 {
    let Some(fg) = bgra(shape, x, y) else { return bg };
    if fg >> 24 == 0 {
        fg | 0xFF00_0000
    } else {
        (bg ^ fg) | 0xFF00_0000
    }
}

/// Color normal: mezcla por alfa.
fn color(shape: &Shape, x: i32, y: i32, bg: u32) -> u32 {
    let Some(fg) = bgra(shape, x, y) else { return bg };
    let a = fg >> 24;
    if a == 0 {
        return bg;
    }
    if a == 255 {
        return fg | 0xFF00_0000;
    }
    let mix = |b: u32, f: u32| ((b * (255 - a) + f * a + 127) / 255) & 0xFF;
    let (b0, g0, r0) = (bg & 0xFF, (bg >> 8) & 0xFF, (bg >> 16) & 0xFF);
    let (b1, g1, r1) = (fg & 0xFF, (fg >> 8) & 0xFF, (fg >> 16) & 0xFF);
    0xFF00_0000 | (mix(r0, r1) << 16) | (mix(g0, g1) << 8) | mix(b0, b1)
}

/// Píxel BGRA del cursor como `0xAARRGGBB`.
fn bgra(shape: &Shape, x: i32, y: i32) -> Option<u32> {
    let i = y as usize * shape.pitch as usize + x as usize * 4;
    let b = shape.data.get(i..i + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(kind: u32, width: u32, height: u32, pitch: u32, data: Vec<u8>) -> Shape {
        Shape { kind, width, height, pitch, data }
    }

    fn pixel(base: &[u8], x: usize, y: usize, pitch: usize) -> u32 {
        let i = y * pitch + x * 4;
        u32::from_le_bytes([base[i], base[i + 1], base[i + 2], base[i + 3]])
    }

    #[test]
    fn color_blends_by_alpha() {
        let s = shape(COLOR, 2, 1, 8, vec![0, 0, 255, 255, 0, 0, 0, 0]);
        let mut base = vec![0x80, 0x40, 0x20, 0xFF, 0x80, 0x40, 0x20, 0xFF];
        let bbox = Rect { x: 0, y: 0, w: 2, h: 1 };
        composite(&s, bbox, bbox, 0, &mut base, 8);
        assert_eq!(pixel(&base, 0, 0, 8), 0xFFFF0000);
        assert_eq!(pixel(&base, 1, 0, 8), 0xFF204080);
    }

    #[test]
    fn monochrome_uses_and_then_xor() {
        let cases = [
            (0x80, 0x00, 0xFF204080),
            (0x00, 0x00, 0xFF000000),
            (0x80, 0x80, 0xFFDFBF7F),
            (0x00, 0x80, 0xFFFFFFFF),
        ];
        for (and, xor, want) in cases {
            let s = shape(MONOCHROME, 1, 1, 1, vec![and, xor]);
            let mut base = vec![0x80, 0x40, 0x20, 0xFF];
            let bbox = Rect { x: 0, y: 0, w: 1, h: 1 };
            composite(&s, bbox, bbox, 0, &mut base, 4);
            assert_eq!(pixel(&base, 0, 0, 4), want, "and {and:#x} xor {xor:#x}");
        }
    }

    #[test]
    fn masked_color_replaces_or_xors() {
        let s = shape(MASKED_COLOR, 2, 1, 8, vec![10, 20, 30, 0, 10, 20, 30, 255]);
        let mut base = vec![0x80, 0x40, 0x20, 0xFF, 0x80, 0x40, 0x20, 0xFF];
        let bbox = Rect { x: 0, y: 0, w: 2, h: 1 };
        composite(&s, bbox, bbox, 0, &mut base, 8);
        assert_eq!(pixel(&base, 0, 0, 8), 0xFF1E140A);
        assert_eq!(pixel(&base, 1, 0, 8), 0xFF3E548A);
    }

    #[test]
    fn rotation_undoes_the_quarter_turn() {
        let s = shape(COLOR, 2, 1, 8, vec![0, 0, 255, 255, 0, 255, 0, 255]);
        let c = Cursor { visible: true, position: (0, 0), shape: Some(s.clone()) };
        let bbox = c.rect(1, (4, 3)).unwrap();
        assert_eq!(bbox, Rect { x: 0, y: 1, w: 1, h: 2 });
        let mut base = vec![0; 1 * 2 * 4];
        composite(&s, bbox, bbox, 1, &mut base, 4);
        assert_eq!(pixel(&base, 0, 0, 4), 0xFF00FF00);
        assert_eq!(pixel(&base, 0, 1, 4), 0xFFFF0000);
    }

    #[test]
    fn clips_off_screen_pixels() {
        let s = shape(COLOR, 4, 4, 16, [0, 0, 255, 255].repeat(16));
        let c = Cursor { visible: true, position: (-2, -2), shape: Some(s.clone()) };
        let bbox = c.rect(0, (10, 10)).unwrap();
        let inter = bbox.clip(10, 10).unwrap();
        assert_eq!(inter, Rect { x: 0, y: 0, w: 2, h: 2 });
        let mut base = vec![0; 2 * 2 * 4];
        composite(&s, bbox, inter, 0, &mut base, 8);
        assert_eq!(pixel(&base, 0, 0, 8), 0xFFFF0000);
        assert_eq!(pixel(&base, 1, 1, 8), 0xFFFF0000);
    }

    #[test]
    fn hidden_cursor_has_no_rect() {
        let c = Cursor { visible: false, position: (10, 10), shape: Some(shape(COLOR, 1, 1, 4, vec![0; 4])) };
        assert!(c.rect(0, (100, 100)).is_none());
    }
}
