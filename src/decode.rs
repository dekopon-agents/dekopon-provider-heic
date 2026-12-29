use heic_rs::context::Context;
use heic_rs::hevc::{self, ChromaFormat, Frame};
use heic_rs::{Image, ImageInfo, Mirror, PixelLayout, Rotation, Transform, color, transform};

use crate::{HeicError, dimensions, error};

const MAX_TILE_EDGE: u32 = 2048;

pub(super) fn photo(
    bytes: &[u8],
    info: &ImageInfo,
    png: bool,
    max_edge: u32,
) -> Result<Image, HeicError> {
    let ctx = Context::open(bytes).map_err(invalid)?;
    let id = info.primary_item;
    let properties = ctx.props(id).map_err(invalid)?;
    let view = View::new(info.coded_width, info.coded_height, &properties.transforms)?;
    let (width, height) = view.size();
    let edge = width.max(height);
    let step = edge.min(max_edge);
    let (width_out, height_out) = ((width * step / edge).max(1), (height * step / edge).max(1));
    let x = samples(view.left, width, width_out);
    let y = samples(view.top, height, height_out);
    let rgb = sample_item(&ctx, id, (info.coded_width, info.coded_height), &x, &y)?;
    let alpha = ctx
        .alpha_item(id)
        .map_err(invalid)?
        .map(|id| sample_item(&ctx, id, (info.coded_width, info.coded_height), &x, &y))
        .transpose()?;
    let layout = if png {
        PixelLayout::Rgba8
    } else {
        PixelLayout::Rgb8
    };
    let mut image = color::convert(
        &rgb,
        alpha.as_ref(),
        properties.nclx.unwrap_or_default(),
        layout,
        u64::from(max_edge).pow(2),
        Some(1),
    )
    .map_err(invalid)?;
    drop((rgb, alpha));
    for operation in properties.transforms {
        image = match operation {
            Transform::Rotate(rotation) => transform::rotate(image, rotation),
            Transform::Mirror(mirror) => transform::mirror(image, mirror),
            Transform::Crop(_) => image,
        };
    }
    Ok(image)
}

/// A clean aperture can follow a rotation. Track the axes until all crops have
/// been mapped back to the coded image, then orient only the smaller result.
struct View {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

impl View {
    fn new(w: u32, h: u32, ops: &[Transform]) -> Result<Self, HeicError> {
        let (mut w, mut h) = (w, h);
        let mut origin = (0, 0);
        let (mut horizontal, mut vertical) = ((1, 0), (0, 1));
        for &op in ops {
            let (x, y) = match op {
                Transform::Crop(crop) => {
                    let (x, y, width, height) =
                        transform::crop_rect(w, h, crop).map_err(invalid)?;
                    origin = point(origin, horizontal, vertical, x, y);
                    (w, h) = (width, height);
                    continue;
                }
                Transform::Rotate(Rotation::Ccw90) => (w - 1, 0),
                Transform::Rotate(Rotation::Ccw180) => (w - 1, h - 1),
                Transform::Rotate(Rotation::Ccw270) => (0, h - 1),
                Transform::Mirror(Mirror::LeftRight) => (w - 1, 0),
                Transform::Mirror(Mirror::TopBottom) => (0, h - 1),
                Transform::Rotate(Rotation::None) => continue,
            };
            origin = point(origin, horizontal, vertical, x, y);
            match op {
                Transform::Rotate(Rotation::Ccw90) => {
                    (horizontal, vertical) = (vertical, negate(horizontal));
                    (w, h) = (h, w);
                }
                Transform::Rotate(Rotation::Ccw180) => {
                    (horizontal, vertical) = (negate(horizontal), negate(vertical));
                }
                Transform::Rotate(Rotation::Ccw270) => {
                    (horizontal, vertical) = (negate(vertical), horizontal);
                    (w, h) = (h, w);
                }
                Transform::Mirror(Mirror::LeftRight) => horizontal = negate(horizontal),
                Transform::Mirror(Mirror::TopBottom) => vertical = negate(vertical),
                _ => {}
            }
        }
        let (end_x, end_y) = point(origin, horizontal, vertical, w - 1, h - 1);
        Ok(Self {
            left: origin.0.min(end_x) as u32,
            top: origin.1.min(end_y) as u32,
            right: origin.0.max(end_x) as u32,
            bottom: origin.1.max(end_y) as u32,
        })
    }

    fn size(&self) -> (u32, u32) {
        (self.right - self.left + 1, self.bottom - self.top + 1)
    }
}

fn point(o: (i32, i32), a: (i32, i32), b: (i32, i32), x: u32, y: u32) -> (i32, i32) {
    (
        o.0 + a.0 * x as i32 + b.0 * y as i32,
        o.1 + a.1 * x as i32 + b.1 * y as i32,
    )
}

fn negate((a, b): (i32, i32)) -> (i32, i32) {
    (-a, -b)
}

fn samples(start: u32, input: u32, output: u32) -> Vec<u32> {
    (0..output)
        .map(|i| start + (2 * i + 1) * input / (2 * output))
        .collect()
}

fn invalid(err: heic_rs::Error) -> HeicError {
    match err {
        heic_rs::Error::Unsupported(_) => {
            error("unsupported-heic", "unsupported HEIC photo feature")
        }
        _ => error("invalid-heic", "invalid or corrupt HEIC photo"),
    }
}

fn sample_item(
    ctx: &Context<'_>,
    id: u32,
    size: (u32, u32),
    x: &[u32],
    y: &[u32],
) -> Result<Frame, HeicError> {
    let props = ctx.props(id).map_err(invalid)?;
    if ctx.meta.props.unknown_essential(id).is_some() {
        return Err(error(
            "unsupported-heic",
            "HEIC has an unsupported essential property",
        ));
    }
    if ctx.coded_size(id, &props).map_err(invalid)? != size {
        return Err(error(
            "invalid-heic",
            "HEIC image and alpha dimensions differ",
        ));
    }
    let Some((grid, tiles)) = ctx.grid(id).map_err(invalid)? else {
        let frame = coded_picture(ctx, id, size)?;
        if x.first() == Some(&0)
            && y.first() == Some(&0)
            && x.len() == size.0 as usize
            && y.len() == size.1 as usize
        {
            return Ok(frame);
        }
        let mut out = sampled_frame(&frame, x, y);
        copy_samples(&frame, &mut out, (0, 0), x, y);
        return Ok(out);
    };

    let first = *tiles.first().ok_or_else(invalid_grid)?;
    let tile_props = ctx.props(first).map_err(invalid)?;
    let (tw, th) = ctx.coded_size(first, &tile_props).map_err(invalid)?;
    if tw == 0
        || th == 0
        || tw.max(th) > MAX_TILE_EDGE
        || (grid.output_width, grid.output_height) != size
        || grid.output_width.div_ceil(tw) != grid.columns
        || grid.output_height.div_ceil(th) != grid.rows
    {
        return Err(invalid_grid());
    }
    let mut output: Option<Frame> = None;
    for (index, id) in tiles.into_iter().enumerate() {
        let left = index as u32 % grid.columns * tw;
        let top = index as u32 / grid.columns * th;
        let tile = coded_picture(ctx, id, (tw, th))?;
        let out = output.get_or_insert_with(|| sampled_frame(&tile, x, y));
        if out.bit_depth != tile.bit_depth || out.chroma != tile.chroma {
            return Err(invalid_grid());
        }
        copy_samples(&tile, out, (left, top), x, y);
    }
    output.ok_or_else(invalid_grid)
}

fn invalid_grid() -> HeicError {
    error(
        "invalid-heic",
        "HEIC tile grid is invalid or exceeds the tile limit",
    )
}

fn coded_picture(ctx: &Context<'_>, id: u32, (w, h): (u32, u32)) -> Result<Frame, HeicError> {
    let props = ctx.props(id).map_err(invalid)?;
    let hvcc = props
        .hvcc
        .as_ref()
        .ok_or_else(|| error("unsupported-heic", "HEIC item has no HEVC configuration"))?;
    let params = hvcc.parameter_sets();
    let sp = hevc::probe(&params).map_err(invalid)?;
    dimensions("An HEVC picture in this HEIC", sp.width, sp.height)?;
    if (sp.width, sp.height) != (w, h) {
        return Err(error(
            "invalid-heic",
            "HEVC picture dimensions differ from HEIF metadata",
        ));
    }
    let bytes = ctx.item_data(id).map_err(invalid)?;
    let nals = hvcc.split_nals(&bytes).map_err(invalid)?;
    let frame = hevc::decode_still(&params, &nals).map_err(invalid)?;
    frame.validate().map_err(invalid)?;
    if (frame.width, frame.height) != (w, h) {
        return Err(error(
            "invalid-heic",
            "decoded HEVC picture dimensions changed",
        ));
    }
    Ok(frame)
}

fn sampled_frame(frame: &Frame, x: &[u32], y: &[u32]) -> Frame {
    let pixels = x.len() * y.len();
    let (cw, ch) = frame.chroma.chroma_size(x.len() as u32, y.len() as u32);
    let chroma_pixels = cw as usize * ch as usize;
    Frame {
        width: x.len() as u32,
        height: y.len() as u32,
        bit_depth: frame.bit_depth,
        chroma: frame.chroma,
        y: vec![0; pixels],
        cb: vec![0; chroma_pixels],
        cr: vec![0; chroma_pixels],
        y_stride: x.len() as u32,
        c_stride: cw,
    }
}

fn copy_samples(src: &Frame, dst: &mut Frame, (left, top): (u32, u32), x: &[u32], y: &[u32]) {
    let x_min = x.partition_point(|&v| v < left);
    let x_max = x.partition_point(|&v| v < left + src.width);
    let y_min = y.partition_point(|&v| v < top);
    let y_max = y.partition_point(|&v| v < top + src.height);
    for (row, &sy) in y.iter().enumerate().take(y_max).skip(y_min) {
        let sy = (sy - top) as usize;
        let source_y = sy * src.y_stride as usize;
        let dest = row * x.len();
        for (column, &sx) in x.iter().enumerate().take(x_max).skip(x_min) {
            let sx = (sx - left) as usize;
            dst.y[dest + column] = src.y[source_y + sx];
        }
    }
    if dst.chroma == ChromaFormat::Monochrome {
        return;
    }
    let (xs, ys) = (src.chroma.x_shift(), src.chroma.y_shift());
    // Align the chroma samples to the output grid, even when a tile starts at an odd output index.
    for cy in (y_min.next_multiple_of(1 << ys)..y_max).step_by(1 << ys) {
        let sy = ((y[cy] - top) >> ys) as usize;
        let src_row = sy * src.c_stride as usize;
        let dst_row = (cy >> ys) * dst.c_stride as usize;
        for cx in (x_min.next_multiple_of(1 << xs)..x_max).step_by(1 << xs) {
            let sx = ((x[cx] - left) >> xs) as usize;
            let out = dst_row + (cx >> xs);
            dst.cb[out] = src.cb[src_row + sx];
            dst.cr[out] = src.cr[src_row + sx];
        }
    }
}

pub(super) fn reduce(image: Image, numerator: u32, denominator: u32) -> Image {
    let width = (image.width * numerator / denominator).max(1);
    let height = (image.height * numerator / denominator).max(1);
    let bpp = image.layout.bytes_per_pixel();
    let mut data = Vec::with_capacity(width as usize * height as usize * bpp);
    let xs = samples(0, image.width, width);
    for y in samples(0, image.height, height) {
        for &x in &xs {
            let i = (y as usize * image.width as usize + x as usize) * bpp;
            data.extend_from_slice(&image.data[i..i + bpp]);
        }
    }
    Image {
        width,
        height,
        data,
        layout: image.layout,
    }
}
