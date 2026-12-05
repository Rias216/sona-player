// todo("windows"): remove
#![cfg_attr(windows, allow(dead_code))]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AtlasTextureId, AtlasTile, Background, Bounds, ContentMask, Corners, Edges, Hsla, Pixels,
    Point, Radians, ScaledPixels, Size, bounds_tree::BoundsTree, point,
};
use std::{
    fmt::Debug,
    iter::Peekable,
    ops::{Add, Range, Sub},
    slice,
};

#[allow(non_camel_case_types, unused)]
pub(crate) type PathVertex_ScaledPixels = PathVertex<ScaledPixels>;

pub(crate) type DrawOrder = u32;

#[derive(Default)]
pub(crate) struct Scene {
    pub(crate) paint_operations: Vec<PaintOperation>,
    operation_indices: [Vec<usize>; PrimitiveKind::Surface as usize + 1],
    sort_order: Vec<usize>,
    primitive_bounds: BoundsTree<ScaledPixels>,
    layer_stack: Vec<DrawOrder>,
    pub(crate) shadows: Vec<Shadow>,
    pub(crate) quads: Vec<Quad>,
    pub(crate) paths: Vec<Path<ScaledPixels>>,
    pub(crate) underlines: Vec<Underline>,
    pub(crate) monochrome_sprites: Vec<MonochromeSprite>,
    pub(crate) polychrome_sprites: Vec<PolychromeSprite>,
    pub(crate) surfaces: Vec<PaintSurface>,
}

impl Scene {
    pub fn clear(&mut self) {
        self.paint_operations.clear();
        for indices in &mut self.operation_indices {
            indices.clear();
        }
        self.primitive_bounds.clear();
        self.layer_stack.clear();
        self.paths.clear();
        self.shadows.clear();
        self.quads.clear();
        self.underlines.clear();
        self.monochrome_sprites.clear();
        self.polychrome_sprites.clear();
        self.surfaces.clear();
    }

    pub fn len(&self) -> usize {
        self.paint_operations.len()
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn damage_from(&self, previous: &Self) -> SceneDamage {
        let new = &self.paint_operations;
        let old = &previous.paint_operations;
        let same = |(a, b): (&PaintOperation, &PaintOperation)| {
            a.same_paint(b, self, previous)
        };
        let prefix = new.iter().zip(old).take_while(|&(a, b)| same((a, b))).count();
        let new = &new[prefix..];
        let old = &old[prefix..];
        let suffix = new.iter().rev().zip(old.iter().rev())
            .take_while(|&(a, b)| same((a, b))).count();
        let new = &new[..new.len() - suffix];
        let old = &old[..old.len() - suffix];

        let mut damage = SceneDamage::None;
        if new.len() == old.len() {
            for (a, b) in new.iter().zip(old) {
                if !same((a, b)) {
                    damage = damage.union(a.damage(self)).union(b.damage(previous));
                }
            }
        } else {
            for operation in new {
                damage = damage.union(operation.damage(self));
            }
            for operation in old {
                damage = damage.union(operation.damage(previous));
            }
        }
        damage
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn damage_for_image(
        &self,
        tile: &AtlasTile,
        changed: Bounds<crate::DevicePixels>,
    ) -> (bool, SceneDamage) {
        let mut visible = false;
        let mut damage = SceneDamage::None;
        let source = (!changed.is_empty()).then(|| {
            // Account for the adjacent texels read by bilinear sampling.
            let filtered = changed.dilate(crate::DevicePixels(1));
            let atlas = filtered + tile.bounds.origin;
            let image = filtered.intersect(&Bounds::new(Point::default(), tile.bounds.size));
            (atlas, image)
        });
        for sprite in &self.polychrome_sprites {
            if sprite.tile.texture_id != tile.texture_id {
                continue;
            }
            let bounds = sprite.bounds.intersect(&sprite.content_mask.bounds);
            if bounds.is_empty() {
                continue;
            }
            if sprite.tile == *tile {
                visible = true;
                if let Some((_, image)) = source {
                    let width = tile.bounds.size.width.0 as f32;
                    let height = tile.bounds.size.height.0 as f32;
                    let map = |p: Point<crate::DevicePixels>| {
                        sprite.bounds.origin + point(
                            sprite.bounds.size.width * (p.x.0 as f32 / width),
                            sprite.bounds.size.height * (p.y.0 as f32 / height),
                        )
                    };
                    let rect = Bounds::from_corners(map(image.origin), map(image.bottom_right()))
                        .intersect(&bounds);
                    if !rect.is_empty() {
                        damage = damage.union(SceneDamage::Region(rect));
                    }
                }
            } else if source.is_some_and(|(atlas, _)| atlas.intersects(&sprite.tile.bounds)) {
                damage = damage.union(SceneDamage::Region(bounds));
            }
        }
        (visible, damage)
    }

    pub fn push_layer(&mut self, bounds: Bounds<ScaledPixels>) {
        let order = self.primitive_bounds.insert(bounds);
        self.layer_stack.push(order);
        self.paint_operations
            .push(PaintOperation::StartLayer(bounds));
    }

    pub fn pop_layer(&mut self) {
        self.layer_stack.pop();
        self.paint_operations.push(PaintOperation::EndLayer);
    }

    pub fn insert_primitive(&mut self, primitive: impl Into<Primitive>) {
        let primitive = primitive.into();
        let clipped_bounds = primitive
            .bounds()
            .intersect(&primitive.content_mask().bounds);

        if clipped_bounds.is_empty() {
            return;
        }

        let order = self
            .layer_stack
            .last()
            .copied()
            .unwrap_or_else(|| self.primitive_bounds.insert(clipped_bounds));
        let (kind, operation) = match primitive {
            Primitive::Shadow(mut shadow) => {
                let operation = PaintOperation::Shadow(self.shadows.len());
                shadow.order = order;
                self.shadows.push(shadow);
                (PrimitiveKind::Shadow, operation)
            }
            Primitive::Quad(mut quad) => {
                let operation = PaintOperation::Quad(self.quads.len());
                quad.order = order;
                self.quads.push(quad);
                (PrimitiveKind::Quad, operation)
            }
            Primitive::Path(mut path) => {
                let operation = PaintOperation::Path(self.paths.len());
                path.order = order;
                self.paths.push(path);
                (PrimitiveKind::Path, operation)
            }
            Primitive::Underline(mut underline) => {
                let operation = PaintOperation::Underline(self.underlines.len());
                underline.order = order;
                self.underlines.push(underline);
                (PrimitiveKind::Underline, operation)
            }
            Primitive::MonochromeSprite(mut sprite) => {
                let operation = PaintOperation::MonochromeSprite(self.monochrome_sprites.len());
                sprite.order = order;
                self.monochrome_sprites.push(sprite);
                (PrimitiveKind::MonochromeSprite, operation)
            }
            Primitive::PolychromeSprite(mut sprite) => {
                let operation = PaintOperation::PolychromeSprite(self.polychrome_sprites.len());
                sprite.order = order;
                self.polychrome_sprites.push(sprite);
                (PrimitiveKind::PolychromeSprite, operation)
            }
            Primitive::Surface(mut surface) => {
                let operation = PaintOperation::Surface(self.surfaces.len());
                surface.order = order;
                self.surfaces.push(surface);
                (PrimitiveKind::Surface, operation)
            }
        };
        self.operation_indices[kind as usize].push(self.paint_operations.len());
        self.paint_operations.push(operation);
    }

    pub fn replay(&mut self, range: Range<usize>, prev_scene: &Scene) {
        for operation in &prev_scene.paint_operations[range] {
            match operation {
                PaintOperation::StartLayer(bounds) => self.push_layer(*bounds),
                PaintOperation::EndLayer => self.pop_layer(),
                _ => self.insert_primitive(operation.primitive(prev_scene)),
            }
        }
    }

    pub(crate) fn replay_scaled(
        &mut self,
        source: &Scene,
        scale: f32,
        offset: Point<ScaledPixels>,
        clip: Bounds<ScaledPixels>,
        opacity: f32,
    ) {
        let project = |bounds: Bounds<ScaledPixels>| bounds.map(|px| px * scale) + offset;
        let mut transform = TransformationMatrix::unit();
        transform.rotation_scale = [[scale, 0.], [0., scale]];
        transform.translation = [offset.x.0, offset.y.0];
        let mut inverse = TransformationMatrix::unit();
        inverse.rotation_scale = [[scale.recip(), 0.], [0., scale.recip()]];
        inverse.translation = [-offset.x.0 / scale, -offset.y.0 / scale];

        for operation in &source.paint_operations {
            let mut primitive = match operation {
                PaintOperation::StartLayer(bounds) => {
                    self.push_layer(project(*bounds).intersect(&clip));
                    continue;
                }
                PaintOperation::EndLayer => {
                    self.pop_layer();
                    continue;
                }
                _ => operation.primitive(source),
            };
            let (bounds, mask) = match &mut primitive {
                Primitive::Shadow(shadow) => {
                    shadow.blur_radius *= scale;
                    shadow.corner_radii = shadow.corner_radii.map(|px| *px * scale);
                    shadow.color = shadow.color.opacity(opacity);
                    (&mut shadow.bounds, &mut shadow.content_mask)
                }
                Primitive::Quad(quad) => {
                    quad.corner_radii = quad.corner_radii.map(|px| *px * scale);
                    quad.border_widths = quad.border_widths.map(|px| *px * scale);
                    quad.background = quad.background.opacity(opacity);
                    quad.border_color = quad.border_color.opacity(opacity);
                    (&mut quad.bounds, &mut quad.content_mask)
                }
                Primitive::Path(path) => {
                    for vertex in &mut path.vertices {
                        vertex.xy_position = vertex.xy_position * scale + offset;
                    }
                    path.color = path.color.opacity(opacity);
                    (&mut path.bounds, &mut path.content_mask)
                }
                Primitive::Underline(underline) => {
                    underline.thickness *= scale;
                    underline.color = underline.color.opacity(opacity);
                    (&mut underline.bounds, &mut underline.content_mask)
                }
                Primitive::MonochromeSprite(sprite) => {
                    if sprite.transformation != TransformationMatrix::unit() {
                        sprite.transformation =
                            transform.compose(sprite.transformation).compose(inverse);
                    }
                    sprite.color = sprite.color.opacity(opacity);
                    (&mut sprite.bounds, &mut sprite.content_mask)
                }
                Primitive::PolychromeSprite(sprite) => {
                    sprite.corner_radii = sprite.corner_radii.map(|px| *px * scale);
                    sprite.opacity *= opacity;
                    (&mut sprite.bounds, &mut sprite.content_mask)
                }
                Primitive::Surface(surface) => (&mut surface.bounds, &mut surface.content_mask),
            };
            *bounds = project(*bounds);
            mask.bounds = project(mask.bounds).intersect(&clip);
            self.insert_primitive(primitive);
        }
    }

    pub fn finish(&mut self) {
        // Sort indices so replay and upload share one copy of each primitive.
        // The insertion index breaks ties in the same order as a stable sort.
        macro_rules! order_primitives {
            ($items:ident, $kind:ident, $key:expr) => {
                sort_primitives(
                    &mut self.$items,
                    &mut self.operation_indices[PrimitiveKind::$kind as usize],
                    &mut self.paint_operations,
                    &mut self.sort_order,
                    $key,
                    PaintOperation::$kind,
                );
            };
        }
        order_primitives!(shadows, Shadow, |item| item.order);
        order_primitives!(quads, Quad, |item| item.order);
        order_primitives!(paths, Path, |item| item.order);
        order_primitives!(underlines, Underline, |item| item.order);
        order_primitives!(monochrome_sprites, MonochromeSprite, |item| (
            item.order,
            item.tile.tile_id
        ));
        order_primitives!(polychrome_sprites, PolychromeSprite, |item| (
            item.order,
            item.tile.tile_id
        ));
        order_primitives!(surfaces, Surface, |item| item.order);
    }

    #[cfg_attr(
        all(
            any(target_os = "linux", target_os = "freebsd"),
            not(any(feature = "x11", feature = "wayland"))
        ),
        allow(dead_code)
    )]
    pub(crate) fn batches(&self) -> impl Iterator<Item = PrimitiveBatch<'_>> {
        BatchIterator {
            shadows: &self.shadows,
            shadows_start: 0,
            shadows_iter: self.shadows.iter().peekable(),
            quads: &self.quads,
            quads_start: 0,
            quads_iter: self.quads.iter().peekable(),
            paths: &self.paths,
            paths_start: 0,
            paths_iter: self.paths.iter().peekable(),
            underlines: &self.underlines,
            underlines_start: 0,
            underlines_iter: self.underlines.iter().peekable(),
            monochrome_sprites: &self.monochrome_sprites,
            monochrome_sprites_start: 0,
            monochrome_sprites_iter: self.monochrome_sprites.iter().peekable(),
            polychrome_sprites: &self.polychrome_sprites,
            polychrome_sprites_start: 0,
            polychrome_sprites_iter: self.polychrome_sprites.iter().peekable(),
            surfaces: &self.surfaces,
            surfaces_start: 0,
            surfaces_iter: self.surfaces.iter().peekable(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Default)]
#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
pub(crate) enum PrimitiveKind {
    Shadow,
    #[default]
    Quad,
    Path,
    Underline,
    MonochromeSprite,
    PolychromeSprite,
    Surface,
}

pub(crate) enum PaintOperation {
    Shadow(usize),
    Quad(usize),
    Path(usize),
    Underline(usize),
    MonochromeSprite(usize),
    PolychromeSprite(usize),
    Surface(usize),
    StartLayer(Bounds<ScaledPixels>),
    EndLayer,
}

impl PaintOperation {
    fn primitive(&self, scene: &Scene) -> Primitive {
        match *self {
            Self::Shadow(index) => scene.shadows[index].clone().into(),
            Self::Quad(index) => scene.quads[index].clone().into(),
            Self::Path(index) => scene.paths[index].clone().into(),
            Self::Underline(index) => scene.underlines[index].clone().into(),
            Self::MonochromeSprite(index) => scene.monochrome_sprites[index].clone().into(),
            Self::PolychromeSprite(index) => scene.polychrome_sprites[index].clone().into(),
            Self::Surface(index) => scene.surfaces[index].clone().into(),
            Self::StartLayer(_) | Self::EndLayer => unreachable!("layers are handled during replay"),
        }
    }
}

fn sort_primitives<T, K: Ord>(
    items: &mut [T],
    operation_indices: &mut [usize],
    operations: &mut [PaintOperation],
    sort_order: &mut Vec<usize>,
    key: impl Fn(&T) -> K,
    operation: impl Fn(usize) -> PaintOperation,
) {
    if items.is_sorted_by_key(&key) {
        return;
    }
    sort_order.clear();
    sort_order.extend(0..items.len());
    sort_order.sort_unstable_by_key(|&index| (key(&items[index]), index));
    for (new, &old) in sort_order.iter().enumerate() {
        operations[operation_indices[old]] = operation(new);
    }
    for start in 0..items.len() {
        let mut index = start;
        loop {
            let next = sort_order[index];
            sort_order[index] = index;
            if next == start {
                break;
            }
            items.swap(index, next);
            operation_indices.swap(index, next);
            index = next;
        }
    }
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Default)]
pub(crate) enum SceneDamage {
    #[default]
    None,
    Region(Bounds<ScaledPixels>),
    Full,
}

#[cfg(target_os = "windows")]
impl SceneDamage {
    pub(crate) fn union(self, other: Self) -> Self {
        match (self, other) {
            (Self::Full, _) | (_, Self::Full) => Self::Full,
            (Self::None, damage) | (damage, Self::None) => damage,
            (Self::Region(a), Self::Region(b)) => Self::Region(a.union(&b)),
        }
    }
}

#[cfg(target_os = "windows")]
impl PaintOperation {
    fn same_paint(&self, other: &Self, scene: &Scene, previous: &Scene) -> bool {
        match (self, other) {
            (Self::Quad(a), Self::Quad(b)) => scene.quads[*a] == previous.quads[*b],
            (Self::Shadow(a), Self::Shadow(b)) => scene.shadows[*a] == previous.shadows[*b],
            (Self::Underline(a), Self::Underline(b)) => {
                scene.underlines[*a] == previous.underlines[*b]
            }
            (Self::MonochromeSprite(a), Self::MonochromeSprite(b)) => {
                scene.monochrome_sprites[*a] == previous.monochrome_sprites[*b]
            }
            (Self::PolychromeSprite(a), Self::PolychromeSprite(b)) => {
                scene.polychrome_sprites[*a] == previous.polychrome_sprites[*b]
            }
            (Self::Surface(a), Self::Surface(b)) => scene.surfaces[*a] == previous.surfaces[*b],
            (Self::StartLayer(a), Self::StartLayer(b)) => a == b,
            (Self::EndLayer, Self::EndLayer) => true,
            (Self::Path(a), Self::Path(b)) => {
                let a = &scene.paths[*a];
                let b = &previous.paths[*b];
                a.order == b.order && a.bounds == b.bounds && a.content_mask == b.content_mask
                    && a.color == b.color && a.vertices == b.vertices
            }
            _ => false,
        }
    }

    fn damage(&self, scene: &Scene) -> SceneDamage {
        let clip = |bounds: Bounds<ScaledPixels>, mask: &ContentMask<ScaledPixels>| {
            bounds.intersect(&mask.bounds)
        };
        let bounds = match *self {
            Self::Path(index) => scene.paths[index].clipped_bounds(),
            Self::Shadow(index) => scene.shadows[index].painted_bounds(),
            Self::MonochromeSprite(index) => scene.monochrome_sprites[index].painted_bounds(),
            Self::Quad(index) => {
                let item = &scene.quads[index];
                clip(item.bounds, &item.content_mask)
            }
            Self::Underline(index) => {
                let item = &scene.underlines[index];
                clip(item.bounds, &item.content_mask)
            }
            Self::PolychromeSprite(index) => {
                let item = &scene.polychrome_sprites[index];
                clip(item.bounds, &item.content_mask)
            }
            Self::Surface(index) => {
                let item = &scene.surfaces[index];
                clip(item.bounds, &item.content_mask)
            }
            Self::StartLayer(_) | Self::EndLayer => return SceneDamage::Full,
        };
        if bounds.is_empty() {
            SceneDamage::None
        } else {
            SceneDamage::Region(bounds)
        }
    }
}

#[derive(Clone)]
#[cfg_attr(target_os = "windows", derive(PartialEq))]
pub(crate) enum Primitive {
    Shadow(Shadow),
    Quad(Quad),
    Path(Path<ScaledPixels>),
    Underline(Underline),
    MonochromeSprite(MonochromeSprite),
    PolychromeSprite(PolychromeSprite),
    Surface(PaintSurface),
}

impl Primitive {
    pub fn bounds(&self) -> &Bounds<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.bounds,
            Primitive::Quad(quad) => &quad.bounds,
            Primitive::Path(path) => &path.bounds,
            Primitive::Underline(underline) => &underline.bounds,
            Primitive::MonochromeSprite(sprite) => &sprite.bounds,
            Primitive::PolychromeSprite(sprite) => &sprite.bounds,
            Primitive::Surface(surface) => &surface.bounds,
        }
    }

    pub fn content_mask(&self) -> &ContentMask<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.content_mask,
            Primitive::Quad(quad) => &quad.content_mask,
            Primitive::Path(path) => &path.content_mask,
            Primitive::Underline(underline) => &underline.content_mask,
            Primitive::MonochromeSprite(sprite) => &sprite.content_mask,
            Primitive::PolychromeSprite(sprite) => &sprite.content_mask,
            Primitive::Surface(surface) => &surface.content_mask,
        }
    }
}

#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
struct BatchIterator<'a> {
    shadows: &'a [Shadow],
    shadows_start: usize,
    shadows_iter: Peekable<slice::Iter<'a, Shadow>>,
    quads: &'a [Quad],
    quads_start: usize,
    quads_iter: Peekable<slice::Iter<'a, Quad>>,
    paths: &'a [Path<ScaledPixels>],
    paths_start: usize,
    paths_iter: Peekable<slice::Iter<'a, Path<ScaledPixels>>>,
    underlines: &'a [Underline],
    underlines_start: usize,
    underlines_iter: Peekable<slice::Iter<'a, Underline>>,
    monochrome_sprites: &'a [MonochromeSprite],
    monochrome_sprites_start: usize,
    monochrome_sprites_iter: Peekable<slice::Iter<'a, MonochromeSprite>>,
    polychrome_sprites: &'a [PolychromeSprite],
    polychrome_sprites_start: usize,
    polychrome_sprites_iter: Peekable<slice::Iter<'a, PolychromeSprite>>,
    surfaces: &'a [PaintSurface],
    surfaces_start: usize,
    surfaces_iter: Peekable<slice::Iter<'a, PaintSurface>>,
}

impl<'a> Iterator for BatchIterator<'a> {
    type Item = PrimitiveBatch<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut orders_and_kinds = [
            (
                self.shadows_iter.peek().map(|s| s.order),
                PrimitiveKind::Shadow,
            ),
            (self.quads_iter.peek().map(|q| q.order), PrimitiveKind::Quad),
            (self.paths_iter.peek().map(|q| q.order), PrimitiveKind::Path),
            (
                self.underlines_iter.peek().map(|u| u.order),
                PrimitiveKind::Underline,
            ),
            (
                self.monochrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::MonochromeSprite,
            ),
            (
                self.polychrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::PolychromeSprite,
            ),
            (
                self.surfaces_iter.peek().map(|s| s.order),
                PrimitiveKind::Surface,
            ),
        ];
        orders_and_kinds.sort_by_key(|(order, kind)| (order.unwrap_or(u32::MAX), *kind));

        let first = orders_and_kinds[0];
        let second = orders_and_kinds[1];
        let (batch_kind, max_order_and_kind) = if first.0.is_some() {
            (first.1, (second.0.unwrap_or(u32::MAX), second.1))
        } else {
            return None;
        };

        match batch_kind {
            PrimitiveKind::Shadow => {
                let shadows_start = self.shadows_start;
                let mut shadows_end = shadows_start + 1;
                self.shadows_iter.next();
                while self
                    .shadows_iter
                    .next_if(|shadow| (shadow.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    shadows_end += 1;
                }
                self.shadows_start = shadows_end;
                Some(PrimitiveBatch::Shadows(
                    &self.shadows[shadows_start..shadows_end],
                ))
            }
            PrimitiveKind::Quad => {
                let quads_start = self.quads_start;
                let mut quads_end = quads_start + 1;
                self.quads_iter.next();
                while self
                    .quads_iter
                    .next_if(|quad| (quad.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    quads_end += 1;
                }
                self.quads_start = quads_end;
                Some(PrimitiveBatch::Quads(&self.quads[quads_start..quads_end]))
            }
            PrimitiveKind::Path => {
                let paths_start = self.paths_start;
                let mut paths_end = paths_start + 1;
                self.paths_iter.next();
                while self
                    .paths_iter
                    .next_if(|path| (path.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    paths_end += 1;
                }
                self.paths_start = paths_end;
                Some(PrimitiveBatch::Paths(&self.paths[paths_start..paths_end]))
            }
            PrimitiveKind::Underline => {
                let underlines_start = self.underlines_start;
                let mut underlines_end = underlines_start + 1;
                self.underlines_iter.next();
                while self
                    .underlines_iter
                    .next_if(|underline| (underline.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    underlines_end += 1;
                }
                self.underlines_start = underlines_end;
                Some(PrimitiveBatch::Underlines(
                    &self.underlines[underlines_start..underlines_end],
                ))
            }
            PrimitiveKind::MonochromeSprite => {
                let texture_id = self.monochrome_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.monochrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.monochrome_sprites_iter.next();
                while self
                    .monochrome_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.monochrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::MonochromeSprites {
                    texture_id,
                    sprites: &self.monochrome_sprites[sprites_start..sprites_end],
                })
            }
            PrimitiveKind::PolychromeSprite => {
                let texture_id = self.polychrome_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.polychrome_sprites_start;
                let mut sprites_end = self.polychrome_sprites_start + 1;
                self.polychrome_sprites_iter.next();
                while self
                    .polychrome_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.polychrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::PolychromeSprites {
                    texture_id,
                    sprites: &self.polychrome_sprites[sprites_start..sprites_end],
                })
            }
            PrimitiveKind::Surface => {
                let surfaces_start = self.surfaces_start;
                let mut surfaces_end = surfaces_start + 1;
                self.surfaces_iter.next();
                while self
                    .surfaces_iter
                    .next_if(|surface| (surface.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    surfaces_end += 1;
                }
                self.surfaces_start = surfaces_end;
                Some(PrimitiveBatch::Surfaces(
                    &self.surfaces[surfaces_start..surfaces_end],
                ))
            }
        }
    }
}

#[derive(Debug)]
#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
pub(crate) enum PrimitiveBatch<'a> {
    Shadows(&'a [Shadow]),
    Quads(&'a [Quad]),
    Paths(&'a [Path<ScaledPixels>]),
    Underlines(&'a [Underline]),
    MonochromeSprites {
        texture_id: AtlasTextureId,
        sprites: &'a [MonochromeSprite],
    },
    PolychromeSprites {
        texture_id: AtlasTextureId,
        sprites: &'a [PolychromeSprite],
    },
    Surfaces(&'a [PaintSurface]),
}

#[cfg(target_os = "windows")]
impl<'a> PrimitiveBatch<'a> {
    pub(crate) fn trim_to_region(self, region: &Bounds<ScaledPixels>) -> Option<Self> {
        let intersects = |bounds: &Bounds<ScaledPixels>, mask: &ContentMask<ScaledPixels>| {
            region.intersects(bounds) && region.intersects(&mask.bounds)
        };
        Some(match self {
            Self::Shadows(items) => Self::Shadows(visible_span(items, |item| {
                region.intersects(&item.painted_bounds())
            })?),
            Self::Quads(items) => Self::Quads(visible_span(items, |item| {
                intersects(&item.bounds, &item.content_mask)
            })?),
            Self::Paths(items) => Self::Paths(visible_span(items, |item| {
                intersects(&item.bounds, &item.content_mask)
            })?),
            Self::Underlines(items) => Self::Underlines(visible_span(items, |item| {
                intersects(&item.bounds, &item.content_mask)
            })?),
            Self::MonochromeSprites { texture_id, sprites } => Self::MonochromeSprites {
                texture_id,
                sprites: visible_span(sprites, |item| {
                    region.intersects(&item.content_mask.bounds)
                        && region.intersects(&item.painted_bounds())
                })?,
            },
            Self::PolychromeSprites { texture_id, sprites } => Self::PolychromeSprites {
                texture_id,
                sprites: visible_span(sprites, |item| intersects(&item.bounds, &item.content_mask))?,
            },
            Self::Surfaces(items) => Self::Surfaces(visible_span(items, |item| {
                intersects(&item.bounds, &item.content_mask)
            })?),
        })
    }
}

#[cfg(target_os = "windows")]
fn visible_span<T>(items: &[T], intersects: impl Fn(&T) -> bool) -> Option<&[T]> {
    // Keep an ordered, contiguous slice for the instance upload. The scissor
    // handles any gaps inside the span.
    let first = items.iter().position(&intersects)?;
    let last = items[first + 1..].iter().rposition(intersects);
    let end = last.map_or(first + 1, |last| first + last + 2);
    Some(&items[first..end])
}

#[derive(Default, Debug, Clone)]
#[cfg_attr(target_os = "windows", derive(PartialEq))]
#[repr(C)]
pub(crate) struct Quad {
    pub order: DrawOrder,
    pub border_style: BorderStyle,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub background: Background,
    pub border_color: Hsla,
    pub corner_radii: Corners<ScaledPixels>,
    pub border_widths: Edges<ScaledPixels>,
}

impl From<Quad> for Primitive {
    fn from(quad: Quad) -> Self {
        Primitive::Quad(quad)
    }
}

#[derive(Debug, Clone)]
#[cfg_attr(target_os = "windows", derive(PartialEq))]
#[repr(C)]
pub(crate) struct Underline {
    pub order: DrawOrder,
    pub pad: u32, // align to 8 bytes
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub thickness: ScaledPixels,
    pub wavy: u32,
}

impl From<Underline> for Primitive {
    fn from(underline: Underline) -> Self {
        Primitive::Underline(underline)
    }
}

#[derive(Debug, Clone)]
#[cfg_attr(target_os = "windows", derive(PartialEq))]
#[repr(C)]
pub(crate) struct Shadow {
    pub order: DrawOrder,
    pub blur_radius: ScaledPixels,
    pub bounds: Bounds<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
}

impl From<Shadow> for Primitive {
    fn from(shadow: Shadow) -> Self {
        Primitive::Shadow(shadow)
    }
}

#[cfg(target_os = "windows")]
impl Shadow {
    fn painted_bounds(&self) -> Bounds<ScaledPixels> {
        self.bounds.dilate(self.blur_radius * 3.0).intersect(&self.content_mask.bounds)
    }
}

/// The style of a border.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[repr(C)]
pub enum BorderStyle {
    /// A solid border.
    #[default]
    Solid = 0,
    /// A dashed border.
    Dashed = 1,
}

/// A data type representing a 2 dimensional transformation that can be applied to an element.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct TransformationMatrix {
    /// 2x2 matrix containing rotation and scale,
    /// stored row-major
    pub rotation_scale: [[f32; 2]; 2],
    /// translation vector
    pub translation: [f32; 2],
}

impl Eq for TransformationMatrix {}

impl TransformationMatrix {
    /// The unit matrix, has no effect.
    pub fn unit() -> Self {
        Self {
            rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
            translation: [0.0, 0.0],
        }
    }

    /// Move the origin by a given point
    pub fn translate(mut self, point: Point<ScaledPixels>) -> Self {
        self.compose(Self {
            rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
            translation: [point.x.0, point.y.0],
        })
    }

    /// Clockwise rotation in radians around the origin
    pub fn rotate(self, angle: Radians) -> Self {
        self.compose(Self {
            rotation_scale: [
                [angle.0.cos(), -angle.0.sin()],
                [angle.0.sin(), angle.0.cos()],
            ],
            translation: [0.0, 0.0],
        })
    }

    /// Scale around the origin
    pub fn scale(self, size: Size<f32>) -> Self {
        self.compose(Self {
            rotation_scale: [[size.width, 0.0], [0.0, size.height]],
            translation: [0.0, 0.0],
        })
    }

    /// Perform matrix multiplication with another transformation
    /// to produce a new transformation that is the result of
    /// applying both transformations: first, `other`, then `self`.
    #[inline]
    pub fn compose(self, other: TransformationMatrix) -> TransformationMatrix {
        if other == Self::unit() {
            return self;
        }
        // Perform matrix multiplication
        TransformationMatrix {
            rotation_scale: [
                [
                    self.rotation_scale[0][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][0],
                    self.rotation_scale[0][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][1],
                ],
                [
                    self.rotation_scale[1][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][0],
                    self.rotation_scale[1][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][1],
                ],
            ],
            translation: [
                self.translation[0]
                    + self.rotation_scale[0][0] * other.translation[0]
                    + self.rotation_scale[0][1] * other.translation[1],
                self.translation[1]
                    + self.rotation_scale[1][0] * other.translation[0]
                    + self.rotation_scale[1][1] * other.translation[1],
            ],
        }
    }

    /// Apply transformation to a point, mainly useful for debugging
    pub fn apply(&self, point: Point<Pixels>) -> Point<Pixels> {
        let input = [point.x.0, point.y.0];
        let mut output = self.translation;
        for (i, output_cell) in output.iter_mut().enumerate() {
            for (k, input_cell) in input.iter().enumerate() {
                *output_cell += self.rotation_scale[i][k] * *input_cell;
            }
        }
        Point::new(output[0].into(), output[1].into())
    }
}

impl Default for TransformationMatrix {
    fn default() -> Self {
        Self::unit()
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(target_os = "windows", derive(PartialEq))]
#[repr(C)]
pub(crate) struct MonochromeSprite {
    pub order: DrawOrder,
    pub pad: u32, // align to 8 bytes
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub tile: AtlasTile,
    pub transformation: TransformationMatrix,
}

impl From<MonochromeSprite> for Primitive {
    fn from(sprite: MonochromeSprite) -> Self {
        Primitive::MonochromeSprite(sprite)
    }
}

#[cfg(target_os = "windows")]
impl MonochromeSprite {
    fn painted_bounds(&self) -> Bounds<ScaledPixels> {
        if self.transformation == TransformationMatrix::unit() {
            return self.bounds.intersect(&self.content_mask.bounds);
        }
        let [[sx, shear_x], [shear_y, sy]] = self.transformation.rotation_scale;
        if shear_x != 0.0 || shear_y != 0.0 {
            return self.content_mask.bounds;
        }
        let [tx, ty] = self.transformation.translation;
        let a = point(
            ScaledPixels(self.bounds.left().0 * sx + tx),
            ScaledPixels(self.bounds.top().0 * sy + ty),
        );
        let b = point(
            ScaledPixels(self.bounds.right().0 * sx + tx),
            ScaledPixels(self.bounds.bottom().0 * sy + ty),
        );
        let bounds = Bounds::from_corners(a.min(&b), a.max(&b));
        bounds.intersect(&self.content_mask.bounds)
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(target_os = "windows", derive(PartialEq))]
#[repr(C)]
pub(crate) struct PolychromeSprite {
    pub order: DrawOrder,
    pub pad: u32, // align to 8 bytes
    pub grayscale: bool,
    pub opacity: f32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub tile: AtlasTile,
}

impl From<PolychromeSprite> for Primitive {
    fn from(sprite: PolychromeSprite) -> Self {
        Primitive::PolychromeSprite(sprite)
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(target_os = "windows", derive(PartialEq))]
pub(crate) struct PaintSurface {
    pub order: DrawOrder,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    #[cfg(target_os = "macos")]
    pub image_buffer: core_video::pixel_buffer::CVPixelBuffer,
}

impl From<PaintSurface> for Primitive {
    fn from(surface: PaintSurface) -> Self {
        Primitive::Surface(surface)
    }
}

/// A line made up of a series of vertices and control points.
#[derive(Clone, Debug)]
#[cfg_attr(target_os = "windows", derive(PartialEq))]
pub struct Path<P: Clone + Debug + Default + PartialEq> {
    pub(crate) order: DrawOrder,
    pub(crate) bounds: Bounds<P>,
    pub(crate) content_mask: ContentMask<P>,
    pub(crate) vertices: Vec<PathVertex<P>>,
    pub(crate) color: Background,
    start: Point<P>,
    current: Point<P>,
    contour_count: usize,
}

impl Path<Pixels> {
    /// Create a new path with the given starting point.
    pub fn new(start: Point<Pixels>) -> Self {
        Self {
            order: DrawOrder::default(),
            vertices: Vec::new(),
            start,
            current: start,
            bounds: Bounds {
                origin: start,
                size: Default::default(),
            },
            content_mask: Default::default(),
            color: Default::default(),
            contour_count: 0,
        }
    }

    /// Scale this path by the given factor.
    pub fn scale(&self, factor: f32) -> Path<ScaledPixels> {
        self.scaled_with_vertices(factor, self.vertices.iter().map(|v| v.scale(factor)).collect())
    }

    pub(crate) fn into_scaled(mut self, factor: f32) -> Path<ScaledPixels> {
        // Both vertex types have the same layout. A consuming map lets Vec
        // reuse the tessellation allocation when converting to device pixels.
        let vertices = std::mem::take(&mut self.vertices)
            .into_iter()
            .map(|vertex| vertex.scale(factor))
            .collect();
        self.scaled_with_vertices(factor, vertices)
    }

    fn scaled_with_vertices(&self, factor: f32, vertices: Vec<PathVertex<ScaledPixels>>) -> Path<ScaledPixels> {
        Path {
            order: self.order,
            bounds: self.bounds.scale(factor),
            content_mask: self.content_mask.scale(factor),
            vertices,
            start: self.start.map(|start| start.scale(factor)),
            current: self.current.scale(factor),
            contour_count: self.contour_count,
            color: self.color,
        }
    }

    /// Move the start, current point to the given point.
    pub fn move_to(&mut self, to: Point<Pixels>) {
        self.contour_count += 1;
        self.start = to;
        self.current = to;
    }

    /// Draw a straight line from the current point to the given point.
    pub fn line_to(&mut self, to: Point<Pixels>) {
        self.contour_count += 1;
        if self.contour_count > 1 {
            self.push_triangle(
                (self.start, self.current, to),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }
        self.current = to;
    }

    /// Draw a curve from the current point to the given point, using the given control point.
    pub fn curve_to(&mut self, to: Point<Pixels>, ctrl: Point<Pixels>) {
        self.contour_count += 1;
        if self.contour_count > 1 {
            self.push_triangle(
                (self.start, self.current, to),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }

        self.push_triangle(
            (self.current, ctrl, to),
            (point(0., 0.), point(0.5, 0.), point(1., 1.)),
        );
        self.current = to;
    }

    /// Push a triangle to the Path.
    pub fn push_triangle(
        &mut self,
        xy: (Point<Pixels>, Point<Pixels>, Point<Pixels>),
        st: (Point<f32>, Point<f32>, Point<f32>),
    ) {
        self.bounds = self
            .bounds
            .union(&Bounds {
                origin: xy.0,
                size: Default::default(),
            })
            .union(&Bounds {
                origin: xy.1,
                size: Default::default(),
            })
            .union(&Bounds {
                origin: xy.2,
                size: Default::default(),
            });

        self.vertices.push(PathVertex {
            xy_position: xy.0,
            st_position: st.0,
        });
        self.vertices.push(PathVertex {
            xy_position: xy.1,
            st_position: st.1,
        });
        self.vertices.push(PathVertex {
            xy_position: xy.2,
            st_position: st.2,
        });
    }
}

impl<T> Path<T>
where
    T: Clone + Debug + Default + PartialEq + PartialOrd + Add<T, Output = T> + Sub<Output = T>,
{
    #[allow(unused)]
    pub(crate) fn clipped_bounds(&self) -> Bounds<T> {
        self.bounds.intersect(&self.content_mask.bounds)
    }
}

impl From<Path<ScaledPixels>> for Primitive {
    fn from(path: Path<ScaledPixels>) -> Self {
        Primitive::Path(path)
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(target_os = "windows", derive(PartialEq))]
#[repr(C)]
pub(crate) struct PathVertex<P: Clone + Debug + Default + PartialEq> {
    pub(crate) xy_position: Point<P>,
    pub(crate) st_position: Point<f32>,
}

impl PathVertex<Pixels> {
    pub fn scale(&self, factor: f32) -> PathVertex<ScaledPixels> {
        PathVertex {
            xy_position: self.xy_position.scale(factor),
            st_position: self.st_position,
        }
    }
}
