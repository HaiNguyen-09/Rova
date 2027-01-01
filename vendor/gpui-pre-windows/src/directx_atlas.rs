use etagere::BucketedAtlasAllocator;
use parking_lot::Mutex;
use std::collections::VecDeque;
use windows::Win32::Graphics::{
    Direct3D11::{
        D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CPU_ACCESS_WRITE,
        D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, ID3D11Device, ID3D11DeviceContext,
        ID3D11ShaderResourceView, ID3D11Texture2D,
    },
    Dxgi::Common::*,
};

use gpui::{
    AtlasBackend, AtlasKey, AtlasState, AtlasTextureId, AtlasTextureKind, AtlasTextureList,
    AtlasTile, Bounds, DevicePixels, PlatformAtlas, Point, Size,
};

/// Number of presented frames to wait before reusing or releasing a removed
/// atlas tile or texture. Matches `BUFFER_COUNT` in `directx_renderer.rs` so
/// in-flight frames on discrete GPUs (NVIDIA/AMD) never sample overwritten data.
const RETIRE_FRAMES: u64 = 3;
/// Maximum number of completely empty, already-retired polychrome textures kept
/// for immediate reuse (e.g. 60fps video frames) without per-frame allocation.
const MAX_SPARE_POLYCHROME: usize = 2;

struct RetiredTile {
    retire_at: u64,
    tile: AtlasTile,
}

struct UploadBuffer {
    texture: ID3D11Texture2D,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    bytes_per_pixel: u32,
}

impl UploadBuffer {
    fn ensure<'a>(
        slot: &'a mut Option<UploadBuffer>,
        device: &ID3D11Device,
        min_w: u32,
        min_h: u32,
        format: DXGI_FORMAT,
        bytes_per_pixel: u32,
    ) -> Option<&'a UploadBuffer> {
        let needs_new = slot
            .as_ref()
            .is_none_or(|b| b.width < min_w || b.height < min_h || b.format != format);
        if needs_new {
            let new_w = slot
                .as_ref()
                .map_or(min_w, |b| b.width.max(min_w))
                .next_multiple_of(256)
                .clamp(256, 16384);
            let new_h = slot
                .as_ref()
                .map_or(min_h, |b| b.height.max(min_h))
                .next_multiple_of(256)
                .clamp(256, 16384);
            let desc = D3D11_TEXTURE2D_DESC {
                Width: new_w,
                Height: new_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
            };
            let mut texture: Option<ID3D11Texture2D> = None;
            unsafe {
                device
                    .CreateTexture2D(&desc, None, Some(&mut texture))
                    .ok()?;
            }
            *slot = Some(UploadBuffer {
                texture: texture?,
                width: new_w,
                height: new_h,
                format,
                bytes_per_pixel,
            });
        }
        slot.as_ref()
    }

    fn upload_to(
        &self,
        device_context: &ID3D11DeviceContext,
        dst: &ID3D11Texture2D,
        bounds: Bounds<DevicePixels>,
        bytes: &[u8],
    ) -> bool {
        let w = bounds.size.width.0.max(0) as u32;
        let h = bounds.size.height.0.max(0) as u32;
        let row_bytes = (w as usize) * (self.bytes_per_pixel as usize);
        if w == 0 || h == 0 || bytes.len() < row_bytes * (h as usize) {
            return false;
        }
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let map_ok = unsafe {
            device_context
                .Map(
                    &self.texture,
                    0,
                    D3D11_MAP_WRITE_DISCARD,
                    0,
                    Some(&mut mapped),
                )
                .is_ok()
        };
        if !map_ok || mapped.pData.is_null() {
            return false;
        }
        let dst_pitch = mapped.RowPitch as usize;
        if dst_pitch < row_bytes {
            unsafe {
                device_context.Unmap(&self.texture, 0);
            }
            return false;
        }
        unsafe {
            let dst_base = mapped.pData as *mut u8;
            let src_base = bytes.as_ptr();
            for row in 0..(h as usize) {
                std::ptr::copy_nonoverlapping(
                    src_base.add(row * row_bytes),
                    dst_base.add(row * dst_pitch),
                    row_bytes,
                );
            }
            device_context.Unmap(&self.texture, 0);
            device_context.CopySubresourceRegion(
                dst,
                0,
                bounds.left().0 as u32,
                bounds.top().0 as u32,
                0,
                &self.texture,
                0,
                Some(&D3D11_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: w,
                    bottom: h,
                    back: 1,
                }),
            );
        }
        true
    }
}

pub(crate) struct DirectXAtlas(Mutex<AtlasState<DirectXAtlasTextures>>);

struct DirectXAtlasTextures {
    device: ID3D11Device,
    device_context: ID3D11DeviceContext,
    monochrome_textures: AtlasTextureList<DirectXAtlasTexture>,
    polychrome_textures: AtlasTextureList<DirectXAtlasTexture>,
    subpixel_textures: AtlasTextureList<DirectXAtlasTexture>,
    /// Stream Tube patch: emptied, already-retired polychrome textures kept for
    /// reuse instead of released every frame.
    spare_polychrome: VecDeque<usize>,
    /// Stream Tube patch: monotonically increasing frame counter bumped on Present.
    frame_index: u64,
    /// Stream Tube patch: removed tiles waiting `RETIRE_FRAMES` before their
    /// atlas rectangle or backing texture can be overwritten/released.
    retired_tiles: VecDeque<RetiredTile>,
    /// Stream Tube patch: reusable `D3D11_USAGE_DYNAMIC` staging textures per
    /// atlas kind so uploads use `WRITE_DISCARD` + `CopySubresourceRegion`
    /// instead of partial-box `UpdateSubresource` on in-flight DEFAULT textures.
    upload_mono: Option<UploadBuffer>,
    upload_poly: Option<UploadBuffer>,
    upload_subpixel: Option<UploadBuffer>,
}

struct DirectXAtlasTexture {
    id: AtlasTextureId,
    format: DXGI_FORMAT,
    bytes_per_pixel: u32,
    allocator: BucketedAtlasAllocator,
    texture: ID3D11Texture2D,
    view: [Option<ID3D11ShaderResourceView>; 1],
    live_atlas_keys: u32,
    pending_deallocs: u32,
}

impl DirectXAtlas {
    pub(crate) fn new(device: &ID3D11Device, device_context: &ID3D11DeviceContext) -> Self {
        DirectXAtlas(Mutex::new(AtlasState::new(DirectXAtlasTextures {
            device: device.clone(),
            device_context: device_context.clone(),
            monochrome_textures: Default::default(),
            polychrome_textures: Default::default(),
            subpixel_textures: Default::default(),
            spare_polychrome: VecDeque::new(),
            frame_index: 0,
            retired_tiles: VecDeque::new(),
            upload_mono: None,
            upload_poly: None,
            upload_subpixel: None,
        })))
    }

    /// Returns the view backing `id`, or `None` once every tile in it has been
    /// removed. A scene can still reference such a texture when a cached view
    /// replays a paint from before the image was dropped, so callers must skip
    /// those sprites rather than assume the texture exists.
    pub(crate) fn get_texture_view(
        &self,
        id: AtlasTextureId,
    ) -> Option<[Option<ID3D11ShaderResourceView>; 1]> {
        let lock = self.0.lock();
        let texture = lock.backend.texture(id)?;
        Some(texture.view.clone())
    }

    /// Advances the atlas frame counter and frees tiles/textures that have been
    /// retired for at least `RETIRE_FRAMES` presented frames.
    pub(crate) fn end_frame(&self) {
        self.0.lock().backend.end_frame();
    }

    pub(crate) fn handle_device_lost(
        &self,
        device: &ID3D11Device,
        device_context: &ID3D11DeviceContext,
    ) {
        let mut lock = self.0.lock();
        lock.clear(|textures| {
            textures.device = device.clone();
            textures.device_context = device_context.clone();
            textures.monochrome_textures = AtlasTextureList::default();
            textures.polychrome_textures = AtlasTextureList::default();
            textures.subpixel_textures = AtlasTextureList::default();
            textures.spare_polychrome.clear();
            textures.frame_index = 0;
            textures.retired_tiles.clear();
            textures.upload_mono = None;
            textures.upload_poly = None;
            textures.upload_subpixel = None;
        });
    }
}

impl PlatformAtlas for DirectXAtlas {
    fn get_or_insert_with<'a>(
        &self,
        key: AtlasKey,
        build: &mut dyn FnMut() -> anyhow::Result<
            Option<(Size<DevicePixels>, std::borrow::Cow<'a, [u8]>)>,
        >,
    ) -> anyhow::Result<Option<AtlasTile>> {
        self.0.lock().get_or_insert_with(key, build)
    }

    fn remove(&self, key: &AtlasKey) {
        self.0.lock().remove(key);
    }
}

impl AtlasBackend for DirectXAtlasTextures {
    fn insert(
        &mut self,
        kind: AtlasTextureKind,
        size: Size<DevicePixels>,
        bytes: &[u8],
    ) -> anyhow::Result<AtlasTile> {
        let tile = self
            .allocate(size, kind)
            .ok_or_else(|| anyhow::anyhow!("failed to allocate"))?;
        let texture_id = tile.texture_id;
        let bounds = tile.bounds;
        let (dst_texture, format, bpp) = {
            let texture = self
                .texture(texture_id)
                .ok_or_else(|| anyhow::anyhow!("allocated tile refers to a missing texture"))?;
            (texture.texture.clone(), texture.format, texture.bytes_per_pixel)
        };
        let row_bytes = bounds.size.width.to_bytes(bpp as u8) as usize;
        let expected = row_bytes * bounds.size.height.0.max(0) as usize;
        if bytes.len() < expected {
            log::error!(
                "DirectXAtlasTexture::upload: source slice is {} bytes but the {}x{} region \
                 requires {} bytes; skipping upload to avoid a driver over-read",
                bytes.len(),
                bounds.size.width.0,
                bounds.size.height.0,
                expected,
            );
            return Ok(tile);
        }
        let upload_slot = match kind {
            AtlasTextureKind::Monochrome => &mut self.upload_mono,
            AtlasTextureKind::Polychrome => &mut self.upload_poly,
            AtlasTextureKind::Subpixel => &mut self.upload_subpixel,
        };
        let w = bounds.size.width.0.max(0) as u32;
        let h = bounds.size.height.0.max(0) as u32;
        let uploaded_via_staging = UploadBuffer::ensure(upload_slot, &self.device, w, h, format, bpp)
            .is_some_and(|buf| buf.upload_to(&self.device_context, &dst_texture, bounds, bytes));
        if !uploaded_via_staging {
            // Fallback only if dynamic staging texture allocation or Map fails.
            let texture = self
                .texture(texture_id)
                .ok_or_else(|| anyhow::anyhow!("allocated tile refers to a missing texture"))?;
            texture.upload_direct(&self.device_context, bounds, bytes);
        }
        Ok(tile)
    }

    fn remove(&mut self, tile: AtlasTile) {
        let id = tile.texture_id;
        let index = id.index as usize;

        let textures = match id.kind {
            AtlasTextureKind::Monochrome => &mut self.monochrome_textures,
            AtlasTextureKind::Polychrome => &mut self.polychrome_textures,
            AtlasTextureKind::Subpixel => &mut self.subpixel_textures,
        };

        let Some(texture_slot) = textures.textures.get_mut(index) else {
            return;
        };
        let Some(texture) = texture_slot.as_mut() else {
            return;
        };
        texture.decrement_ref_count();
        texture.pending_deallocs += 1;
        // Stream Tube patch: defer allocator deallocation and texture recycling
        // by RETIRE_FRAMES presented frames so discrete GPUs (NVIDIA/AMD) never
        // sample overwritten/freed atlas memory from in-flight frames.
        self.retired_tiles.push_back(RetiredTile {
            retire_at: self.frame_index.wrapping_add(RETIRE_FRAMES),
            tile,
        });
    }
}

impl DirectXAtlasTextures {
    fn end_frame(&mut self) {
        self.frame_index = self.frame_index.wrapping_add(1);
        while self
            .retired_tiles
            .front()
            .is_some_and(|r| r.retire_at <= self.frame_index)
        {
            let Some(retired) = self.retired_tiles.pop_front() else {
                break;
            };
            self.finalize_remove(retired.tile);
        }
    }

    fn finalize_remove(&mut self, tile: AtlasTile) {
        let id = tile.texture_id;
        let index = id.index as usize;

        let textures = match id.kind {
            AtlasTextureKind::Monochrome => &mut self.monochrome_textures,
            AtlasTextureKind::Polychrome => &mut self.polychrome_textures,
            AtlasTextureKind::Subpixel => &mut self.subpixel_textures,
        };

        let Some(texture_slot) = textures.textures.get_mut(index) else {
            return;
        };
        let Some(mut texture) = texture_slot.take() else {
            return;
        };
        texture.allocator.deallocate(tile.tile_id.into());
        texture.pending_deallocs = texture.pending_deallocs.saturating_sub(1);
        if !texture.is_unreferenced() {
            *texture_slot = Some(texture);
            return;
        }
        if id.kind != AtlasTextureKind::Polychrome {
            textures.free_list.push(index);
            return;
        }
        // Keep up to MAX_SPARE_POLYCHROME empty, already-retired textures ready
        // for reuse (e.g. video frames).
        *texture_slot = Some(texture);
        if !self.spare_polychrome.contains(&index) {
            self.spare_polychrome.push_back(index);
        }
        while self.spare_polychrome.len() > MAX_SPARE_POLYCHROME {
            let Some(evict) = self.spare_polychrome.pop_front() else {
                break;
            };
            if evict == index {
                continue;
            }
            let list = &mut self.polychrome_textures;
            if let Some(slot) = list.textures.get_mut(evict) {
                if slot.as_ref().is_some_and(|t| t.is_unreferenced()) {
                    *slot = None;
                    list.free_list.push(evict);
                }
            }
        }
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
                AtlasTextureKind::Subpixel => &mut self.subpixel_textures,
            };

            if let Some(tile) = textures
                .iter_mut()
                .rev()
                .find_map(|texture| texture.allocate(size))
            {
                if texture_kind == AtlasTextureKind::Polychrome {
                    let idx = tile.texture_id.index as usize;
                    self.spare_polychrome.retain(|&p| p != idx);
                }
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
        let size = min_size.min(&MAX_ATLAS_SIZE).max(&DEFAULT_ATLAS_SIZE);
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
            AtlasTextureKind::Subpixel => {
                pixel_format = DXGI_FORMAT_R8G8B8A8_UNORM;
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
            AtlasTextureKind::Subpixel => &mut self.subpixel_textures,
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
            format: pixel_format,
            bytes_per_pixel,
            allocator: etagere::BucketedAtlasAllocator::new(device_size_to_etagere(size)),
            texture,
            view,
            live_atlas_keys: 0,
            pending_deallocs: 0,
        };
        if let Some(ix) = index {
            texture_list.textures[ix] = Some(atlas_texture);
            texture_list.textures.get_mut(ix).unwrap().as_mut()
        } else {
            texture_list.textures.push(Some(atlas_texture));
            texture_list.textures.last_mut().unwrap().as_mut()
        }
    }

    fn texture(&self, id: AtlasTextureId) -> Option<&DirectXAtlasTexture> {
        let textures = match id.kind {
            AtlasTextureKind::Monochrome => &self.monochrome_textures,
            AtlasTextureKind::Polychrome => &self.polychrome_textures,
            AtlasTextureKind::Subpixel => &self.subpixel_textures,
        };
        textures.textures.get(id.index as usize)?.as_ref()
    }
}

impl DirectXAtlasTexture {
    fn allocate(&mut self, size: Size<DevicePixels>) -> Option<AtlasTile> {
        let allocation = self.allocator.allocate(device_size_to_etagere(size))?;
        let tile = AtlasTile {
            texture_id: self.id,
            tile_id: allocation.id.into(),
            bounds: Bounds {
                origin: etagere_point_to_device(allocation.rectangle.min),
                size,
            },
            padding: 0,
        };
        self.live_atlas_keys += 1;
        Some(tile)
    }

    fn upload_direct(
        &self,
        device_context: &ID3D11DeviceContext,
        bounds: Bounds<DevicePixels>,
        bytes: &[u8],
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
                bounds.size.width.to_bytes(self.bytes_per_pixel as u8),
                0,
            );
        }
    }

    fn decrement_ref_count(&mut self) {
        self.live_atlas_keys = self.live_atlas_keys.saturating_sub(1);
    }

    fn is_unreferenced(&self) -> bool {
        self.live_atlas_keys == 0 && self.pending_deallocs == 0
    }
}

fn device_size_to_etagere(size: Size<DevicePixels>) -> etagere::Size {
    etagere::Size::new(size.width.into(), size.height.into())
}

fn etagere_point_to_device(value: etagere::Point) -> Point<DevicePixels> {
    Point {
        x: DevicePixels::from(value.x),
        y: DevicePixels::from(value.y),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ImageId, RenderImageParams};
    use std::borrow::Cow;
    use windows::Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_WARP,
            Direct3D11::{
                D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                D3D11_CREATE_DEVICE_DEBUG, D3D11_MAP_READ, D3D11_SDK_VERSION,
                D3D11_USAGE_STAGING, D3D11CreateDevice,
            },
        },
    };

    fn create_atlas() -> Option<(ID3D11Device, ID3D11DeviceContext, DirectXAtlas)> {
        let mut device: Option<ID3D11Device> = None;
        let mut device_context: Option<ID3D11DeviceContext> = None;
        // Prefer the D3D11 debug layer when available to catch any SRV/copy hazards.
        let mut ok = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_DEBUG,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut device_context),
            )
        }
        .is_ok();
        if !ok {
            device = None;
            device_context = None;
            ok = unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut device_context),
                )
            }
            .is_ok();
        }
        if !ok {
            return None;
        }
        let device = device?;
        let device_context = device_context?;
        let atlas = DirectXAtlas::new(&device, &device_context);
        Some((device, device_context, atlas))
    }

    fn make_image_key(image_id: usize) -> AtlasKey {
        AtlasKey::Image(RenderImageParams {
            image_id: ImageId(image_id),
            frame_index: 0,
        })
    }

    fn insert_tile(atlas: &DirectXAtlas, key: AtlasKey, size: Size<DevicePixels>) -> AtlasTile {
        insert_tile_with_color(atlas, key, size, [0u8; 4])
    }

    fn insert_tile_with_color(
        atlas: &DirectXAtlas,
        key: AtlasKey,
        size: Size<DevicePixels>,
        bgra: [u8; 4],
    ) -> AtlasTile {
        let count = (size.width.0 as usize) * (size.height.0 as usize);
        let mut bytes = Vec::with_capacity(count * 4);
        for _ in 0..count {
            bytes.extend_from_slice(&bgra);
        }
        atlas
            .get_or_insert_with(key, &mut || Ok(Some((size, Cow::Owned(bytes.clone())))))
            .expect("allocation should succeed")
            .expect("callback returns Some")
    }

    fn readback_tile_pixels(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        atlas: &DirectXAtlas,
        tile: AtlasTile,
    ) -> Vec<u8> {
        let tex = {
            let lock = atlas.0.lock();
            lock.backend
                .texture(tile.texture_id)
                .expect("tile texture must stay alive while in flight")
                .texture
                .clone()
        };
        let w = tile.bounds.size.width.0 as u32;
        let h = tile.bounds.size.height.0 as u32;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        unsafe {
            device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .expect("staging texture");
            let staging = staging.unwrap();
            ctx.CopySubresourceRegion(
                &staging,
                0,
                0,
                0,
                0,
                &tex,
                0,
                Some(&D3D11_BOX {
                    left: tile.bounds.left().0 as u32,
                    top: tile.bounds.top().0 as u32,
                    front: 0,
                    right: tile.bounds.right().0 as u32,
                    bottom: tile.bounds.bottom().0 as u32,
                    back: 1,
                }),
            );
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("map staging");
            let row_bytes = (w as usize) * 4;
            let mut out = vec![0u8; row_bytes * (h as usize)];
            let src = mapped.pData as *const u8;
            for r in 0..(h as usize) {
                std::ptr::copy_nonoverlapping(
                    src.add(r * mapped.RowPitch as usize),
                    out.as_mut_ptr().add(r * row_bytes),
                    row_bytes,
                );
            }
            ctx.Unmap(&staging, 0);
            out
        }
    }

    #[test]
    fn test_remove_deallocates_tile_space_for_reuse() {
        let Some((_device, _ctx, atlas)) = create_atlas() else {
            return;
        };

        let small = Size {
            width: DevicePixels(64),
            height: DevicePixels(64),
        };
        let big = Size {
            width: DevicePixels(700),
            height: DevicePixels(700),
        };

        let keeper_key = make_image_key(1);
        let big_key_a = make_image_key(2);
        let big_key_b = make_image_key(3);

        let keeper_tile = insert_tile(&atlas, keeper_key, small);
        let tile_a = insert_tile(&atlas, big_key_a.clone(), big);
        assert_eq!(keeper_tile.texture_id, tile_a.texture_id);

        atlas.remove(&big_key_a);
        // Space must NOT be handed back while frames referencing tile_a are in flight.
        let tile_in_flight = insert_tile(&atlas, make_image_key(99), big);
        assert_ne!(tile_in_flight.bounds, tile_a.bounds);
        atlas.remove(&make_image_key(99));

        for _ in 0..RETIRE_FRAMES {
            atlas.end_frame();
        }

        let tile_b = insert_tile(&atlas, big_key_b, big);
        // Either the spare texture (1) or the retired slot in texture 0 may satisfy the first big tile;
        // a second big tile must fit back into texture 0's deallocated tile_a slot without growing to texture 2.
        let tile_c = insert_tile(&atlas, make_image_key(4), big);
        assert!(
            (tile_b.texture_id == keeper_tile.texture_id && tile_b.bounds == tile_a.bounds)
                || (tile_c.texture_id == keeper_tile.texture_id && tile_c.bounds == tile_a.bounds),
            "retired slot on texture 0 should be reused after RETIRE_FRAMES"
        );
    }

    #[test]
    fn test_deferred_retire_and_staging_upload_preserve_in_flight_pixels() {
        let Some((device, ctx, atlas)) = create_atlas() else {
            return;
        };
        // Non-power-of-two dimensions stress RowPitch alignment on NVIDIA/AMD/WARP.
        let sizes = [
            Size { width: DevicePixels(63), height: DevicePixels(65) },
            Size { width: DevicePixels(333), height: DevicePixels(187) },
            Size { width: DevicePixels(641), height: DevicePixels(361) },
            Size { width: DevicePixels(959), height: DevicePixels(539) },
        ];
        let red = [0u8, 0, 255, 255];
        let green = [0u8, 255, 0, 255];
        let blue = [255u8, 0, 0, 255];

        let t_a = insert_tile_with_color(&atlas, make_image_key(10), sizes[2], red);
        let t_keep = insert_tile_with_color(&atlas, make_image_key(11), sizes[0], blue);
        assert_eq!(readback_tile_pixels(&device, &ctx, &atlas, t_a)[..4], red);

        // Simulate remove + immediate next-frame insert (classic discrete GPU flash race).
        atlas.remove(&make_image_key(10));
        let t_b = insert_tile_with_color(&atlas, make_image_key(12), sizes[2], green);
        assert_ne!(
            (t_b.texture_id, t_b.bounds),
            (t_a.texture_id, t_a.bounds),
            "in-flight tile slot must not be reused on the same frame"
        );
        // Pixels of the removed tile must stay completely intact for RETIRE_FRAMES - 1 presents.
        for _ in 0..(RETIRE_FRAMES - 1) {
            let px_a = readback_tile_pixels(&device, &ctx, &atlas, t_a);
            assert!(px_a.chunks_exact(4).all(|c| c == red));
            atlas.end_frame();
        }
        let px_b = readback_tile_pixels(&device, &ctx, &atlas, t_b);
        assert!(px_b.chunks_exact(4).all(|c| c == green));
        let px_keep = readback_tile_pixels(&device, &ctx, &atlas, t_keep);
        assert!(px_keep.chunks_exact(4).all(|c| c == blue));

        // Simulate 120 frames of rapid thumbnail churn across varied non-aligned sizes.
        let mut live: Vec<(usize, AtlasTile, [u8; 4])> = vec![
            (11, t_keep, blue),
            (12, t_b, green),
        ];
        for frame in 0..120usize {
            let key_id = 100 + frame;
            let sz = sizes[frame % sizes.len()];
            let color = [
                ((frame * 37) & 0xff) as u8,
                ((frame * 73) & 0xff) as u8,
                ((frame * 131) & 0xff) as u8,
                255,
            ];
            let tile = insert_tile_with_color(&atlas, make_image_key(key_id), sz, color);
            live.push((key_id, tile, color));

            // Spot-check that both the newly uploaded tile and the oldest live tile match exactly.
            let got_new = readback_tile_pixels(&device, &ctx, &atlas, tile);
            assert!(
                got_new.chunks_exact(4).all(|c| c == color),
                "pixel mismatch on frame {frame}"
            );
            let (_, old_tile, old_color) = live[0];
            let got_old = readback_tile_pixels(&device, &ctx, &atlas, old_tile);
            assert!(
                got_old.chunks_exact(4).all(|c| c == old_color),
                "existing live tile corrupted on frame {frame}"
            );

            if live.len() > 8 {
                let (drop_id, _, _) = live.remove(0);
                atlas.remove(&make_image_key(drop_id));
            }
            atlas.end_frame();
        }
    }
}
