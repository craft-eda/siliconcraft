use crate::LayerVisibility;

/// Stable identifier within one fixture.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ObjectId(pub u32);

/// World rectangle. Samples use illustrative units; real scenes use source DBU.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    #[must_use]
    pub fn intersects(self, other: Self) -> bool {
        self.x < other.x + other.width
            && self.x + self.width > other.x
            && self.y < other.y + other.height
            && self.y + self.height > other.y
    }

    #[must_use]
    pub fn contains(self, point: [f64; 2]) -> bool {
        point[0] >= self.x
            && point[0] <= self.x + self.width
            && point[1] >= self.y
            && point[1] <= self.y + self.height
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectKind {
    Macro,
    Cell,
    Port,
}

#[derive(Clone, Debug)]
pub struct Object {
    pub id: ObjectId,
    pub name: String,
    pub master: String,
    pub parent: String,
    pub bounds: Rect,
    pub kind: ObjectKind,
}

/// Small, deterministic sample. Every geometry value is illustrative.
pub struct Fixture {
    objects: Vec<Object>,
    background_cells: Vec<Rect>,
}

impl Fixture {
    /// Empty startup data, with no sample geometry allocated.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            objects: Vec::new(),
            background_cells: Vec::new(),
        }
    }
    #[must_use]
    #[allow(
        clippy::too_many_lines,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )] // Synthetic coordinates and count are fixed.
    pub fn sample() -> Self {
        let mut objects = Vec::with_capacity(34);
        for i in 0..16_u32 {
            let col = f64::from(i % 4);
            let row = f64::from(i / 4);
            let width = if i % 3 == 0 { 160.0 } else { 86.0 };
            objects.push(Object {
                id: ObjectId(i),
                name: format!("bank_{i}"),
                master: "MEMORY_512X64".into(),
                parent: "u_core/u_memory".into(),
                bounds: Rect {
                    x: 100.0 + col * 217.0,
                    y: 87.0 + row * 139.0,
                    width,
                    height: 76.0,
                },
                kind: ObjectKind::Macro,
            });
        }
        // The first seven selectable cells are shared with the timing fixture.
        let timing_cells = [
            ("u_core/u_decode", "op_reg[0]", "DFFHQX2", 230.0, 402.0),
            ("u_core/u_alu", "U12", "NAND2X1", 320.0, 402.0),
            ("u_core/u_alu", "U23", "AOI21X1", 403.0, 354.0),
            ("u_core/u_alu", "U41", "XOR2X1", 490.0, 354.0),
            ("u_core/u_alu", "U58", "BUFX4", 573.0, 306.0),
            ("u_core/u_alu", "U67", "NOR2X1", 661.0, 306.0),
            ("u_core/u_alu", "capture_reg", "DFFHQX1", 750.0, 258.0),
        ];
        for (id, (parent, name, master, x, y)) in (16_u32..=22).zip(timing_cells) {
            objects.push(Object {
                id: ObjectId(id),
                name: name.into(),
                master: master.into(),
                parent: parent.into(),
                bounds: Rect {
                    x,
                    y,
                    width: 8.0,
                    height: 3.0,
                },
                kind: ObjectKind::Cell,
            });
        }
        for i in 23..32_u32 {
            objects.push(Object {
                id: ObjectId(i),
                name: format!("cell_{i}"),
                master: "NAND2X1".into(),
                parent: "u_core/u_logic".into(),
                bounds: Rect {
                    x: 410.0 + f64::from((i - 23) % 5) * 18.0,
                    y: 286.0 + f64::from((i - 23) / 5) * 10.0,
                    width: 12.0,
                    height: 6.0,
                },
                kind: ObjectKind::Cell,
            });
        }
        for (i, name, y) in [(32, "clk", 182.0), (33, "reset_n", 430.0)] {
            objects.push(Object {
                id: ObjectId(i),
                name: name.into(),
                master: "PORT".into(),
                parent: "top".into(),
                bounds: Rect {
                    x: 64.0,
                    y,
                    width: 7.0,
                    height: 7.0,
                },
                kind: ObjectKind::Port,
            });
        }
        let macro_bounds: Vec<Rect> = objects
            .iter()
            .filter(|object| object.kind == ObjectKind::Macro)
            .map(|object| object.bounds)
            .collect();
        let mut slots = Vec::new();
        for row in 0..342_u32 {
            for col in 0..1800_u32 {
                let x = 83.0 + f64::from(col) * 0.465;
                let y = 65.0 + f64::from(row) * 1.49;
                let channel = (x > 337.0 && x < 377.0)
                    || (x > 675.0 && x < 716.0)
                    || (y > 281.0 && y < 332.0)
                    || y > 550.0;
                let sparse =
                    ((x / 36.0).floor() * 17.0 + (y / 19.0).floor() * 13.0) as u32 % 11 < 2;
                if channel || sparse {
                    continue;
                }
                let cell = Rect {
                    x,
                    y,
                    width: 0.25 + f64::from(col % 3) * 0.04,
                    height: 0.95,
                };
                if macro_bounds.iter().any(|bounds| {
                    cell.intersects(Rect {
                        x: bounds.x - 2.0,
                        y: bounds.y - 2.0,
                        width: bounds.width + 4.0,
                        height: bounds.height + 4.0,
                    })
                }) {
                    continue;
                }
                slots.push(cell);
            }
        }
        let background_cells = (0..200_000_usize)
            .filter_map(|index| slots.get(index * slots.len() / 200_000).copied())
            .collect();
        Self {
            objects,
            background_cells,
        }
    }

    #[must_use]
    pub fn background_cells(&self) -> &[Rect] {
        &self.background_cells
    }

    #[must_use]
    pub fn objects(&self) -> &[Object] {
        &self.objects
    }

    #[must_use]
    pub fn object(&self, id: ObjectId) -> Option<&Object> {
        self.objects
            .get(usize::try_from(id.0).ok()?)
            .filter(|object| object.id == id)
    }

    #[must_use]
    pub const fn bounds(&self) -> Rect {
        Rect {
            x: 65.0,
            y: 44.0,
            width: 870.0,
            height: 553.0,
        }
    }

    #[must_use]
    pub fn pick_many(&self, area: Rect, visibility: &LayerVisibility) -> Vec<ObjectId> {
        self.objects
            .iter()
            .filter(|object| visibility.show(object.kind) && object.bounds.intersects(area))
            .map(|object| object.id)
            .collect()
    }

    #[must_use]
    pub fn pick(&self, point: [f64; 2], visibility: &LayerVisibility) -> Option<ObjectId> {
        self.objects
            .iter()
            .rev()
            .find(|object| visibility.show(object.kind) && object.bounds.contains(point))
            .map(|object| object.id)
    }
}
