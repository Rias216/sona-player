use collections::FxHashMap;
use etagere::BucketedAtlasAllocator;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::Graphics::{
    Direct3D11::{
        D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
        ID3D11Device, ID3D11DeviceContext, ID3D11ShaderResourceView, ID3D11Texture2D,
    },
    Dxgi::Common::*,
};

use crate::{
    AtlasKey, AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, DevicePixels, PlatformAtlas,
    Point, RenderGlyphParams, Size, TextSystem, platform::AtlasTextureList,
};

pub(crate) struct DirectXAtlas {
    state: Mutex<DirectXAtlasState>,
    clear_epoch: AtomicU64,
}

struct DirectXAtlasState {
    device: ID3D11Device,
    device_context: ID3D11DeviceContext,
    monochrome_textures: AtlasTextureList<DirectXAtlasTexture>,
    polychrome_textures: AtlasTextureList<DirectXAtlasTexture>,
    tiles_by_key: FxHashMap<AtlasKey, Option<(AtlasTile, Point<DevicePixels>)>>,
}

struct DirectXAtlasTexture {
    id: AtlasTextureId,
    bytes_per_pixel: u32,
    allocator: BucketedAtlasAllocator,
    texture: ID3D11Texture2D,
    view: [Option<ID3D11ShaderResourceView>; 1],
    live_atlas_keys: u32,
}

impl DirectXAtlas {
    pub(crate) fn new(device: &ID3D11Device, device_context: &ID3D11DeviceContext) -> Self {
        Self {
            state: Mutex::new(DirectXAtlasState {
                device: device.clone(),
                device_context: device_context.clone(),
                monochrome_textures: Default::default(),
                polychrome_textures: Default::default(),
                tiles_by_key: Default::default(),
            }),
            clear_epoch: AtomicU64::new(0),
        }
    }

    pub(crate) fn get_texture_view(
        &self,
        id: AtlasTextureId,
    ) -> [Option<ID3D11ShaderResourceView>; 1] {
        let lock = self.state.lock();
        let tex = lock.texture(id);
        tex.view.clone()
    }

    pub(crate) fn handle_device_lost(
        &self,
        device: &ID3D11Device,
        device_context: &ID3D11DeviceContext,
    ) {
        let mut lock = self.state.lock();
        lock.device = device.clone();
        lock.device_context = device_context.clone();
        lock.monochrome_textures = AtlasTextureList::default();
        lock.polychrome_textures = AtlasTextureList::default();
        lock.tiles_by_key.clear();
        self.clear_epoch.fetch_add(1, Ordering::Relaxed);
    }
}

impl PlatformAtlas for DirectXAtlas {
    fn get_or_insert_with<'a>(
        &self,
        key: &AtlasKey,
        build: &mut dyn FnMut() -> anyhow::Result<
            Option<(Size<DevicePixels>, std::borrow::Cow<'a, [u8]>)>,
        >,
    ) -> anyhow::Result<Option<AtlasTile>> {
        let mut lock = self.state.lock();
        if let Some(entry) = lock.tiles_by_key.get(key) {
            return Ok(entry.as_ref().map(|(tile, _)| tile.clone()));
        }
        let Some((size, bytes)) = build()? else {
            return Ok(None);
        };
        let tile = lock.upload_tile(size, key.texture_kind(), &bytes)?;
        lock.tiles_by_key
            .insert(key.clone(), Some((tile.clone(), Point::default())));
        Ok(Some(tile))
    }

    fn get_or_insert_glyph(
        &self,
        params: &RenderGlyphParams,
        text_system: &TextSystem,
    ) -> anyhow::Result<Option<(AtlasTile, Point<DevicePixels>)>> {
        let key = AtlasKey::Glyph(params.clone());
        let mut lock = self.state.lock();
        if let Some(entry) = lock.tiles_by_key.get(&key) {
            return Ok(entry.clone());
        }
        let bounds = text_system.raster_bounds(params)?;
        let entry = if bounds.is_empty() {
            None
        } else {
            let (size, bytes) = text_system.rasterize_glyph(params, bounds)?;
            let tile = lock.upload_tile(size, key.texture_kind(), &bytes)?;
            Some((tile, bounds.origin))
        };
        lock.tiles_by_key.insert(key, entry.clone());
        Ok(entry)
    }

    fn replace_image(
        &self,
        key: &AtlasKey,
        size: Size<DevicePixels>,
        changed: Bounds<DevicePixels>,
        pixels: &[u8],
    ) -> Option<AtlasTile> {
        let lock = self.state.lock();
        let (tile, _) = lock.tiles_by_key.get(key)?.as_ref()?;
        if tile.bounds.size != size {
            return None;
        }
        if !changed.is_empty() {
            let texture = lock.texture(tile.texture_id);
            let pitch = size.width.to_bytes(texture.bytes_per_pixel as u8);
            let offset = changed.origin.y.0 as usize * pitch as usize
                + changed.origin.x.0 as usize * texture.bytes_per_pixel as usize;
            texture.upload_rows(
                &lock.device_context,
                changed + tile.bounds.origin,
                &pixels[offset..],
                pitch,
            );
        }
        Some(tile.clone())
    }

    fn remove(&self, key: &AtlasKey) {
        if matches!(key, AtlasKey::Glyph(_)) {
            self.clear_epoch.fetch_add(1, Ordering::Relaxed);
        }
        let mut lock = self.state.lock();

        let Some(Some((tile, _))) = lock.tiles_by_key.remove(key) else {
            return;
        };
        let id = tile.texture_id;

        let textures = match id.kind {
            AtlasTextureKind::Monochrome => &mut lock.monochrome_textures,
            AtlasTextureKind::Polychrome => &mut lock.polychrome_textures,
        };

        let Some(texture_slot) = textures.textures.get_mut(id.index as usize) else {
            return;
        };

        if let Some(mut texture) = texture_slot.take() {
            texture.allocator.deallocate(etagere::AllocId::deserialize(tile.tile_id.0));
            texture.live_atlas_keys -= 1;
            if texture.is_unreferenced() {
                textures.free_list.push(texture.id.index as usize);
            } else {
                *texture_slot = Some(texture);
            }
        }
    }

    fn clear_epoch(&self) -> u64 {
        self.clear_epoch.load(Ordering::Relaxed)
    }
}

impl DirectXAtlasState {
    fn upload_tile(
        &mut self,
        size: Size<DevicePixels>,
        kind: AtlasTextureKind,
        pixels: &[u8],
    ) -> anyhow::Result<AtlasTile> {
        let tile = self
            .allocate(size, kind)
            .ok_or_else(|| anyhow::anyhow!("failed to allocate"))?;
        self.texture(tile.texture_id)
            .upload(&self.device_context, tile.bounds, pixels);
        Ok(tile)
    }

    fn allocate(
        &mut self,
        size: Size<DevicePixels>,
        texture_kind: AtlasTextureKind,
    ) -> Option<AtlasTile> {
        {
            let textures = match texture_kind {
                AtlasTextureKind::Monochrome => &mut self.monochrome_textures,
                AtlasTextureKind::Polychrome => &mut self.polychrome_textures,
            };

            if let Some(tile) = textures
                .iter_mut()
                .rev()
                .find_map(|texture| texture.allocate(size))
            {
                return Some(tile);
            }
        }

        let texture = self.push_texture(size, texture_kind)?;
        texture.allocate(size)
    }

    fn push_texture(
        &mut self,
        min_size: Size<DevicePixels>,
        kind: AtlasTextureKind,
    ) -> Option<&mut DirectXAtlasTexture> {
        const DEFAULT_ATLAS_SIZE: Size<DevicePixels> = Size {
            width: DevicePixels(1024),
            height: DevicePixels(1024),
        };
        // Max texture size for DirectX. See:
        // https://learn.microsoft.com/en-us/windows/win32/direct3d11/overviews-direct3d-11-resources-limits
        const MAX_ATLAS_SIZE: Size<DevicePixels> = Size {
            width: DevicePixels(16384),
            height: DevicePixels(16384),
        };
        let min_size = min_size.min(&MAX_ATLAS_SIZE);
        let size = if min_size.width > DEFAULT_ATLAS_SIZE.width
            || min_size.height > DEFAULT_ATLAS_SIZE.height
        {
            // Oversized artwork already needs a new page. Keep its short side
            // close to the artwork height or width, with space for filtering.
            min_size.map(|side| {
                if side < DEFAULT_ATLAS_SIZE.width {
                    DevicePixels((side.0 / 64 + 1) * 64)
                } else {
                    side
                }
            })
        } else if kind == AtlasTextureKind::Polychrome
            && min_size.width.0 <= 512
            && min_size.height.0 <= 512
            && self.polychrome_textures.textures.is_empty()
        {
            // A player with only cover art and theatre layers needs a fraction
            // of a 4 MiB color page. Keep full-size pages for larger libraries.
            Size { width: DevicePixels(512), height: DevicePixels(512) }
        } else {
            DEFAULT_ATLAS_SIZE
        };
        let pixel_format;
        let bind_flag;
        let bytes_per_pixel;
        match kind {
            AtlasTextureKind::Monochrome => {
                pixel_format = DXGI_FORMAT_R8_UNORM;
                bind_flag = D3D11_BIND_SHADER_RESOURCE;
                bytes_per_pixel = 1;
            }
            AtlasTextureKind::Polychrome => {
                pixel_format = DXGI_FORMAT_B8G8R8A8_UNORM;
                bind_flag = D3D11_BIND_SHADER_RESOURCE;
                bytes_per_pixel = 4;
            }
        }
        let texture_desc = D3D11_TEXTURE2D_DESC {
            Width: size.width.0 as u32,
            Height: size.height.0 as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: pixel_format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind_flag.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture: Option<ID3D11Texture2D> = None;
        unsafe {
            // This only returns None if the device is lost, which we will recreate later.
            // So it's ok to return None here.
            self.device
                .CreateTexture2D(&texture_desc, None, Some(&mut texture))
                .ok()?;
        }
        let texture = texture.unwrap();

        let texture_list = match kind {
            AtlasTextureKind::Monochrome => &mut self.monochrome_textures,
            AtlasTextureKind::Polychrome => &mut self.polychrome_textures,
        };
        let index = texture_list.free_list.pop();
        let view = unsafe {
            let mut view = None;
            self.device
                .CreateShaderResourceView(&texture, None, Some(&mut view))
                .ok()?;
            [view]
        };
        let atlas_texture = DirectXAtlasTexture {
            id: AtlasTextureId {
                index: index.unwrap_or(texture_list.textures.len()) as u32,
                kind,
            },
            bytes_per_pixel,
            allocator: etagere::BucketedAtlasAllocator::new(size.into()),
            texture,
            view,
            live_atlas_keys: 0,
        };
        if let Some(ix) = index {
            texture_list.textures[ix] = Some(atlas_texture);
            texture_list.textures.get_mut(ix).unwrap().as_mut()
        } else {
            texture_list.textures.push(Some(atlas_texture));
            texture_list.textures.last_mut().unwrap().as_mut()
        }
    }

    fn texture(&self, id: AtlasTextureId) -> &DirectXAtlasTexture {
        let textures = match id.kind {
            crate::AtlasTextureKind::Monochrome => &self.monochrome_textures,
            crate::AtlasTextureKind::Polychrome => &self.polychrome_textures,
        };
        textures[id.index as usize].as_ref().unwrap()
    }
}

impl DirectXAtlasTexture {
    fn allocate(&mut self, size: Size<DevicePixels>) -> Option<AtlasTile> {
        let allocation = self.allocator.allocate(size.into())?;
        let tile = AtlasTile {
            texture_id: self.id,
            tile_id: allocation.id.into(),
            bounds: Bounds {
                origin: allocation.rectangle.min.into(),
                size,
            },
            padding: 0,
        };
        self.live_atlas_keys += 1;
        Some(tile)
    }

    fn upload(
        &self,
        device_context: &ID3D11DeviceContext,
        bounds: Bounds<DevicePixels>,
        bytes: &[u8],
    ) {
        self.upload_rows(
            device_context,
            bounds,
            bytes,
            bounds.size.width.to_bytes(self.bytes_per_pixel as u8),
        );
    }

    fn upload_rows(
        &self,
        device_context: &ID3D11DeviceContext,
        bounds: Bounds<DevicePixels>,
        bytes: &[u8],
        pitch: u32,
    ) {
        unsafe {
            device_context.UpdateSubresource(
                &self.texture,
                0,
                Some(&D3D11_BOX {
                    left: bounds.left().0 as u32,
                    top: bounds.top().0 as u32,
                    front: 0,
                    right: bounds.right().0 as u32,
                    bottom: bounds.bottom().0 as u32,
                    back: 1,
                }),
                bytes.as_ptr() as _,
                pitch,
                0,
            );
        }
    }

    fn is_unreferenced(&self) -> bool {
        self.live_atlas_keys == 0
    }
}

impl From<Size<DevicePixels>> for etagere::Size {
    fn from(size: Size<DevicePixels>) -> Self {
        etagere::Size::new(size.width.into(), size.height.into())
    }
}

impl From<etagere::Point> for Point<DevicePixels> {
    fn from(value: etagere::Point) -> Self {
        Point {
            x: DevicePixels::from(value.x),
            y: DevicePixels::from(value.y),
        }
    }
}
