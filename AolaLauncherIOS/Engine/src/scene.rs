//! A self-contained SWF made from vector paths. It goes through the same
//! player clock, viewport and renderer as the online movie. No asset download.
use ruffle_core::{swf::*, tag_utils::SwfMovieData};
use std::f32::consts::TAU;

pub const NIGHT: Color = Color::from_rgb(0x08132b, 255);
pub const TOUCH: Color = Color::from_rgb(0x15435b, 255);
const FRAMES: u16 = 120;

fn px(n: i32) -> Twips {
    Twips::new(n * 20)
}

fn star(id: u16, color: Color) -> Tag<'static> {
    let path = [
        (0, -100),
        (10, -45),
        (21, -21),
        (45, -10),
        (100, 0),
        (45, 10),
        (21, 21),
        (10, 45),
        (0, 100),
        (-10, 45),
        (-21, 21),
        (-45, 10),
        (-100, 0),
        (-45, -10),
        (-21, -21),
        (-10, -45),
        (0, -100),
    ];
    let mut shape = vec![ShapeRecord::StyleChange(Box::new(StyleChangeData {
        move_to: Some(Point::new(px(0), px(-100))),
        fill_style_0: None,
        fill_style_1: Some(1),
        line_style: None,
        new_styles: None,
    }))];
    shape.extend(path.windows(2).map(|w| ShapeRecord::StraightEdge {
        delta: PointDelta::new(px(w[1].0 - w[0].0), px(w[1].1 - w[0].1)),
    }));
    let bounds = Rectangle {
        x_min: px(-100),
        x_max: px(100),
        y_min: px(-100),
        y_max: px(100),
    };
    Tag::DefineShape(Box::new(Shape {
        id,
        version: 3,
        edge_bounds: bounds.clone(),
        shape_bounds: bounds,
        flags: ShapeFlag::empty(),
        styles: ShapeStyles {
            fill_styles: vec![FillStyle::Color(color)],
            line_styles: vec![],
        },
        shape,
    }))
}

fn place(id: u16, depth: u16, first: bool, x: f32, y: f32, size: f32, angle: f32) -> Tag<'static> {
    let s = Fixed16::from_f32(size / 100.0);
    let matrix = Matrix::translate(Twips::from_pixels(x.into()), Twips::from_pixels(y.into()))
        * Matrix::rotate(angle)
        * Matrix::scale(s, s);
    Tag::PlaceObject(Box::new(PlaceObject {
        version: 2,
        action: if first {
            PlaceObjectAction::Place(id)
        } else {
            PlaceObjectAction::Modify
        },
        depth,
        matrix: Some(matrix),
        color_transform: None,
        ratio: None,
        name: None,
        clip_depth: None,
        class_name: None,
        filters: None,
        background_color: None,
        clip_actions: None,
        has_image: false,
        is_bitmap_cached: None,
        is_visible: None,
        blend_mode: None,
        amf_data: None,
    }))
}

pub fn movie() -> Result<SwfMovieData, ()> {
    let header = Header {
        compression: Compression::None,
        version: 8,
        stage_size: Rectangle {
            x_min: px(0),
            y_min: px(0),
            x_max: px(960),
            y_max: px(560),
        },
        frame_rate: Fixed8::from_f32(30.0),
        num_frames: FRAMES,
    };
    let mut tags = vec![
        Tag::SetBackgroundColor(NIGHT),
        star(1, Color::from_rgb(0x64ead6, 255)),
        star(2, Color::from_rgb(0x6177ff, 255)),
        star(3, Color::WHITE),
        star(4, Color::from_rgb(0x8eaeff, 110)),
    ];
    for i in 0..90 {
        let x = ((i * 379 + 41) % 941) as f32;
        let y = ((i * 171 + 97) % 551) as f32;
        tags.push(place(4, i + 1, true, x, y, 2.0 + (i % 5) as f32, 0.0));
    }
    for frame in 0..FRAMES {
        let t = TAU * f32::from(frame) / f32::from(FRAMES);
        let first = frame == 0;
        let r = 85.0 + 7.0 * (2.0 * t).sin();
        tags.push(place(2, 100, first, 480., 280., r + 14., -t * 0.5));
        tags.push(place(1, 101, first, 480., 280., r, t * 0.5));
        tags.push(place(3, 102, first, 480., 280., r * 0.44, t * 0.5));
        for i in 0..24 {
            let a = t - f32::from(i) * 0.071;
            let x = 480.0 + 272.0 * a.cos();
            let y = 280.0 + 118.0 * a.sin() - 64.0 * a.cos();
            tags.push(place(
                if i == 0 {
                    3
                } else if i < 9 {
                    1
                } else {
                    2
                },
                103 + i,
                first,
                x,
                y,
                if i == 0 { 29. } else { 10.0 - i as f32 * 0.34 },
                -t,
            ));
        }
        tags.push(Tag::ShowFrame);
    }
    let mut bytes = Vec::new();
    write_swf(&header, &tags, &mut bytes).map_err(|_| ())?;
    SwfMovieData::from_data(&bytes, "file:///offline/orbit.swf".into(), None, None).map_err(|_| ())
}
