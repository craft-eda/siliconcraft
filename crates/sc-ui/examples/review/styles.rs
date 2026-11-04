//! Native style review using layer names and directions from the pinned kits.
//! Geometry is illustrative. This is not a LEF parser or a design fixture.
use sc_ui::view_style::{LayerScheme, preview};
use sc_view::response::{LayerContent, RoutingDirection, TechnologyLayer, TechnologyLayerKind};

// SKY130 source: nix/sky130.nix, sky130_fd_sc_hd__nom.tlef.
// ASAP7 source: nix/asap7.nix, asap7_tech_1x_201209.lef.
// Both start routing with vertical, then alternate horizontal/vertical.
fn catalog(devices: &[&str], names: &[&str], cuts: &[&str]) -> Vec<TechnologyLayer> {
    let mut result = Vec::with_capacity(devices.len() + names.len() * 2);
    for (index, name) in devices.iter().enumerate() {
        let id = u32::try_from(index).expect("fixed review catalog");
        result.push(TechnologyLayer {
            id,
            name: (*name).into(),
            kind: TechnologyLayerKind::Masterslice,
            direction: None,
            stack_order: id,
            lower_routing_layer: None,
            content: LayerContent::Unknown,
        });
    }
    for (index, name) in names.iter().enumerate() {
        let routing_id =
            u32::try_from(devices.len() + index * 2 + 1).expect("fixed review catalog");
        result.push(TechnologyLayer {
            id: routing_id - 1,
            name: cuts[index].into(),
            kind: TechnologyLayerKind::Cut,
            direction: None,
            stack_order: routing_id - 1,
            lower_routing_layer: (index > 0).then(|| routing_id - 2),
            content: LayerContent::Unknown,
        });
        result.push(TechnologyLayer {
            id: routing_id,
            name: (*name).into(),
            kind: TechnologyLayerKind::Routing,
            direction: Some(if index % 2 == 0 {
                RoutingDirection::Vertical
            } else {
                RoutingDirection::Horizontal
            }),
            stack_order: routing_id,
            lower_routing_layer: None,
            content: LayerContent::Unknown,
        });
    }
    result
}

pub(super) fn show(ui: &mut egui::Ui) {
    ui.painter()
        .rect_filled(ui.max_rect(), 0.0, ui.visuals().panel_fill);
    ui.heading("Layout layer styles");
    ui.label("Pinned technology stacks, illustrative geometry. Colours and patterns use the production painter.");
    let sky = catalog(
        &["nwell", "pwell"],
        &["li1", "met1", "met2", "met3", "met4", "met5"],
        &["licon", "mcon", "via", "via2", "via3", "via4"],
    );
    let asap = catalog(
        &["nwell", "pwell", "Gate", "Active"],
        &["M1", "M2", "M3", "M4", "M5", "M6", "M7", "M8", "M9", "Pad"],
        &["V0", "V1", "V2", "V3", "V4", "V5", "V6", "V7", "V8", "V9"],
    );
    ui.columns(2, |columns| {
        columns[0].heading("SKY130");
        columns[0].label("Generated");
        preview(&mut columns[0], &sky, LayerScheme::Generated);
        columns[0].label("Classic");
        preview(&mut columns[0], &sky, LayerScheme::Classic);
        columns[1].heading("ASAP7");
        columns[1].label("Generated");
        preview(&mut columns[1], &asap, LayerScheme::Generated);
        columns[1].label("Classic");
        preview(&mut columns[1], &asap, LayerScheme::Classic);
    });
}
