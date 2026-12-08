//! 品牌图标：圆盘 + 下落箭头，按像素 alpha 渲染。
//!
//! 托盘图标需要真正的位图（HICON），所以这里用纯计算渲染：柔和投影、竖向渐变、
//! 顶部高光、内外描边、箭头微投影，形状与悬浮窗里用 CPUI 画的一致。

/// 圆盘在图标里的起止位置（留出投影的余地）。
const DISC_START: f32 = 0.04;
const DISC_END: f32 = 0.96;
/// 圆盘半径（图标边长为 1）。
const RADIUS: f32 = 0.46;
/// 箭头多边形（相对于圆盘包围盒的 0–1 坐标）。
const ARROW: [(f32, f32); 7] = [
    (0.42, 0.20),
    (0.58, 0.20),
    (0.58, 0.48),
    (0.73, 0.48),
    (0.50, 0.79),
    (0.27, 0.48),
    (0.42, 0.48),
];

const WHITE: [f32; 3] = [1.0, 1.0, 1.0];
const BLACK: [f32; 3] = [0.0, 0.0, 0.0];
/// 箭头的下缘颜色（#E2F0FF）。
const ARROW_BOTTOM: [f32; 3] = [0.886, 0.941, 1.0];

/// 渲染成 RGBA8（行优先，左上角开始）。
pub fn render(red: u8, green: u8, blue: u8, size: u32) -> Vec<u8> {
    let size = size.clamp(8, 512) as usize;
    let base = [
        f32::from(red) / 255.0,
        f32::from(green) / 255.0,
        f32::from(blue) / 255.0,
    ];
    let light = mix(base, WHITE, 0.32);
    let dark = mix(base, BLACK, 0.30);

    // 每像素 4×4 采样做抗锯齿。
    const SAMPLES: usize = 4;
    let sample_count = (SAMPLES * SAMPLES) as f32;

    let mut pixels = vec![0u8; size * size * 4];
    for row in 0..size {
        for column in 0..size {
            let mut accumulated = [0f32; 4];
            for sample_row in 0..SAMPLES {
                for sample_column in 0..SAMPLES {
                    let x = (column as f32 + (sample_column as f32 + 0.5) / SAMPLES as f32)
                        / size as f32;
                    let y = (row as f32 + (sample_row as f32 + 0.5) / SAMPLES as f32) / size as f32;
                    let sample = shade(x, y, light, dark);
                    for channel in 0..4 {
                        accumulated[channel] += sample[channel];
                    }
                }
            }

            let alpha = accumulated[3] / sample_count;
            let (red, green, blue) = if alpha > 0.000_1 {
                (
                    accumulated[0] / sample_count / alpha,
                    accumulated[1] / sample_count / alpha,
                    accumulated[2] / sample_count / alpha,
                )
            } else {
                (0.0, 0.0, 0.0)
            };

            let offset = (row * size + column) * 4;
            pixels[offset] = to_byte(red);
            pixels[offset + 1] = to_byte(green);
            pixels[offset + 2] = to_byte(blue);
            pixels[offset + 3] = to_byte(alpha);
        }
    }
    pixels
}

/// 一个采样点的预乘颜色。
fn shade(x: f32, y: f32, light: [f32; 3], dark: [f32; 3]) -> [f32; 4] {
    let dx = x - 0.5;
    let dy = y - 0.5;
    let distance = (dx * dx + dy * dy).sqrt();
    let mut out = [0f32; 4];

    // 柔和投影：两层下移的圆，叠出渐弱的月牙影。
    for (offset, expand, alpha) in [(0.010f32, 0.010f32, 0.24f32), (0.020, 0.022, 0.12)] {
        let cy = dy - offset;
        let radius = RADIUS + expand;
        if dx * dx + cy * cy <= radius * radius {
            out = over(out, BLACK, alpha);
        }
    }

    if distance <= RADIUS {
        // 主盘：竖向渐变 + 顶部高光。
        let t = ((y - DISC_START) / (DISC_END - DISC_START)).clamp(0.0, 1.0);
        let mut color = mix(light, dark, t);

        let hx = dx / 0.36;
        let hy = (y - 0.24) / 0.30;
        let highlight = 1.0 - (hx * hx + hy * hy);
        if highlight > 0.0 {
            color = mix(color, WHITE, 0.35 * highlight.sqrt());
        }
        out = over(out, color, 1.0);

        // 外圈收边、内圈提亮。
        if distance > RADIUS - 0.020 {
            out = over(out, BLACK, 0.27);
        } else if distance > RADIUS - 0.045 {
            out = over(out, WHITE, 0.10);
        }

        // 箭头：微投影 + 白色渐变。
        if inside_polygon(&ARROW, x, y, 0.016) {
            out = over(out, BLACK, 0.20);
        }
        if inside_polygon(&ARROW, x, y, 0.0) {
            let t = ((y - 0.24) / 0.55).clamp(0.0, 1.0);
            out = over(out, mix(WHITE, ARROW_BOTTOM, t), 1.0);
        }
    }

    out
}

/// 预乘 alpha 的 over 合成。
fn over(dst: [f32; 4], rgb: [f32; 3], alpha: f32) -> [f32; 4] {
    let alpha = alpha.clamp(0.0, 1.0);
    let rest = 1.0 - alpha;
    [
        dst[0] * rest + rgb[0] * alpha,
        dst[1] * rest + rgb[1] * alpha,
        dst[2] * rest + rgb[2] * alpha,
        dst[3] * rest + alpha,
    ]
}

/// 判断点是否在箭头多边形内；`offset` 是垂直下移量（用来画投影）。
fn inside_polygon(points: &[(f32, f32)], x: f32, y: f32, offset: f32) -> bool {
    let y = y - offset;
    let mut inside = false;
    let mut previous = points.len() - 1;
    for current in 0..points.len() {
        let (x1, y1) = unit(points[current]);
        let (x2, y2) = unit(points[previous]);
        if (y1 > y) != (y2 > y) && x < (x2 - x1) * (y - y1) / (y2 - y1) + x1 {
            inside = !inside;
        }
        previous = current;
    }
    inside
}

/// 圆盘包围盒里的坐标换成整张图标的坐标。
fn unit(point: (f32, f32)) -> (f32, f32) {
    (
        DISC_START + point.0 * (DISC_END - DISC_START),
        DISC_START + point.1 * (DISC_END - DISC_START),
    )
}

fn mix(from: [f32; 3], to: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        from[0] + (to[0] - from[0]) * t,
        from[1] + (to[1] - from[1]) * t,
        from[2] + (to[2] - from[2]) * t,
    ]
}

fn to_byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_at(pixels: &[u8], size: usize, x: usize, y: usize) -> u8 {
        pixels[(y * size + x) * 4 + 3]
    }

    #[test]
    fn renders_rgba_of_the_requested_size() {
        let pixels = render(0x4A, 0x90, 0xD9, 32);
        assert_eq!(pixels.len(), 32 * 32 * 4);
    }

    #[test]
    fn center_is_opaque_and_corners_are_clear() {
        let size = 64;
        let pixels = render(0x4A, 0x90, 0xD9, size);
        assert_eq!(alpha_at(&pixels, size as usize, 32, 32), 255);
        assert_eq!(alpha_at(&pixels, size as usize, 0, 0), 0);
        assert_eq!(alpha_at(&pixels, size as usize, size as usize - 1, 0), 0);
    }

    #[test]
    fn disc_keeps_the_profile_color() {
        let size = 32;
        let pixels = render(0x4A, 0x90, 0xD9, size);
        // 圆盘下方偏离中心处，蓝色分量应当明显高于红色。
        let offset = ((size as usize * 3 / 4) * size as usize + size as usize / 2) * 4;
        assert!(pixels[offset + 2] > pixels[offset], "应当是蓝色调的圆盘");
        assert!(pixels[offset + 3] > 200);
    }
}
