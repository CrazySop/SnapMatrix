use windows::Win32::Graphics::Direct2D::{
    Common::{D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN},
    ID2D1Factory, ID2D1PathGeometry,
};
use windows_numerics::Vector2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    New,
    Region,
    Window,
    Full,
    Select,
    Rect,
    Ellipse,
    Arrow,
    Pen,
    Text,
    Mosaic,
    Step,
    Undo,
    Redo,
    Pin,
    Save,
    Word,
    Excel,
    Settings,
    Check,
    Close,
    Down,
}

impl Icon {
    // Ordered 20 DIP polylines. Each path is built once per factory.
    pub fn geometry(self, factory: &ID2D1Factory) -> windows::core::Result<ID2D1PathGeometry> {
        let lines: &[&[u8]] = match self {
            Self::New => &[&[10, 3, 10, 17], &[3, 10, 17, 10]],
            Self::Region => &[
                &[3, 8, 3, 3, 8, 3],
                &[12, 3, 17, 3, 17, 8],
                &[17, 12, 17, 17, 12, 17],
                &[8, 17, 3, 17, 3, 12],
            ],
            Self::Window => &[&[3, 16, 3, 4, 17, 4, 17, 16, 3, 16], &[3, 8, 17, 8]],
            Self::Full => &[
                &[3, 7, 3, 3, 7, 3],
                &[3, 3, 8, 8],
                &[13, 3, 17, 3, 17, 7],
                &[17, 3, 12, 8],
                &[3, 13, 3, 17, 7, 17],
                &[3, 17, 8, 12],
                &[13, 17, 17, 17, 17, 13],
                &[17, 17, 12, 12],
            ],
            Self::Select => &[&[4, 2, 17, 10, 11, 11, 15, 17, 12, 18, 8, 12, 4, 16, 4, 2]],
            Self::Rect => &[&[3, 4, 17, 4, 17, 16, 3, 16, 3, 4]],
            Self::Ellipse => &[&[
                2, 10, 3, 7, 6, 5, 10, 4, 14, 5, 17, 7, 18, 10, 17, 13, 14, 15, 10, 16, 6, 15, 3,
                13, 2, 10,
            ]],
            Self::Arrow => &[&[3, 17, 16, 4], &[8, 4, 16, 4, 16, 12]],
            Self::Pen => &[&[3, 17, 4, 12, 14, 2, 18, 6, 8, 16, 3, 17], &[11, 5, 15, 9]],
            Self::Text => &[
                &[3, 7, 3, 4, 17, 4, 17, 7],
                &[10, 4, 10, 16],
                &[7, 16, 13, 16],
            ],
            Self::Mosaic => &[
                &[3, 3, 9, 3, 9, 9, 3, 9, 3, 3],
                &[12, 4, 17, 4, 17, 9, 12, 9, 12, 4],
                &[3, 12, 8, 12, 8, 17, 3, 17, 3, 12],
                &[11, 11, 17, 11, 17, 17, 11, 17, 11, 11],
            ],
            Self::Step => &[
                &[8, 3, 6, 17],
                &[14, 3, 12, 17],
                &[4, 7, 17, 7],
                &[3, 13, 16, 13],
            ],
            Self::Undo => &[
                &[7, 3, 3, 7, 7, 11],
                &[3, 7, 13, 7, 16, 9, 17, 12, 15, 15, 9, 15],
            ],
            Self::Redo => &[
                &[13, 3, 17, 7, 13, 11],
                &[17, 7, 7, 7, 4, 9, 3, 12, 5, 15, 11, 15],
            ],
            Self::Pin => &[
                &[
                    11, 2, 18, 9, 15, 9, 11, 13, 11, 16, 4, 9, 7, 9, 11, 5, 11, 2,
                ],
                &[8, 12, 3, 17],
            ],
            Self::Save => &[
                &[3, 3, 14, 3, 17, 6, 17, 17, 3, 17, 3, 3],
                &[7, 3, 7, 8, 13, 8, 13, 3],
                &[7, 17, 7, 12, 13, 12, 13, 17],
            ],
            Self::Word => &[
                &[4, 17, 4, 2, 12, 2, 16, 6, 16, 17, 4, 17],
                &[7, 8, 8, 14, 10, 10, 12, 14, 13, 8],
            ],
            Self::Excel => &[
                &[3, 3, 17, 3, 17, 17, 3, 17, 3, 3],
                &[3, 7, 17, 7],
                &[12, 7, 12, 17],
                &[5, 10, 9, 14],
                &[9, 10, 5, 14],
            ],
            Self::Settings => &[
                &[
                    8, 2, 12, 2, 13, 5, 16, 5, 18, 8, 16, 10, 18, 12, 16, 15, 13, 15, 12, 18, 8,
                    18, 7, 15, 4, 15, 2, 12, 4, 10, 2, 8, 4, 5, 7, 5, 8, 2,
                ],
                &[
                    7, 10, 8, 8, 10, 7, 12, 8, 13, 10, 12, 12, 10, 13, 8, 12, 7, 10,
                ],
            ],
            Self::Check => &[&[3, 10, 8, 15, 17, 5]],
            Self::Close => &[&[5, 5, 15, 15], &[15, 5, 5, 15]],
            Self::Down => &[&[5, 8, 10, 13, 15, 8]],
        };
        unsafe {
            let path = factory.CreatePathGeometry()?;
            let sink = path.Open()?;
            for points in lines {
                for (i, xy) in points.chunks_exact(2).enumerate() {
                    let v = Vector2 {
                        X: xy[0] as f32,
                        Y: xy[1] as f32,
                    };
                    if i == 0 {
                        sink.BeginFigure(v, D2D1_FIGURE_BEGIN_HOLLOW)
                    } else {
                        sink.AddLine(v)
                    }
                }
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close()?;
            Ok(path)
        }
    }
}
