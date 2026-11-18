//! Decodificador de papéis de parede em vídeo com aceleração de hardware via Windows Media Foundation (WMF).

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tracing::{error, info};
use windows::{
    Win32::Foundation::*,
    Win32::Graphics::Direct3D::Fxc::*,
    Win32::Graphics::Direct3D::*,
    Win32::Graphics::Direct3D11::*,
    Win32::Graphics::Dxgi::Common::*,
    Win32::Media::MediaFoundation::*,
    Win32::System::Com::StructuredStorage::PROPVARIANT,
    Win32::System::Com::*,
    core::*,
};

use super::Wallpaper;
use crate::render::RenderSurface;
use crate::render::pipeline::ShaderConstants;

const VIDEO_HLSL: &str = r#"
cbuffer VideoConstants : register(b0) {
    float4 fade;   // x = escurecimento da playlist; y = mistura com o começo do vídeo (loop sem corte)
};

struct VSOutput {
    float4 pos : SV_POSITION;
    float2 uv : TEXCOORD0;
};

VSOutput vs_main(uint id : SV_VertexID) {
    VSOutput output;
    output.uv = float2((id << 1) & 2, id & 2);
    output.pos = float4(output.uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    return output;
}

Texture2D videoTexture : register(t0);   // quadro atual
Texture2D videoNext : register(t1);      // cópia do começo, entrando no fim do loop
SamplerState videoSampler : register(s0);

float4 ps_main(VSOutput input) : SV_TARGET {
    float4 c = lerp(videoTexture.Sample(videoSampler, input.uv), videoNext.Sample(videoSampler, input.uv), saturate(fade.y));
    return float4(c.rgb * (1.0 - saturate(fade.x)), 1.0);
}
"#;

/// Decodificação e conversão de cor na GPU: o Media Foundation entrega os quadros como texturas D3D11 do mesmo dispositivo
/// (sem passar pela memória do sistema) e o quadro é copiado GPU para GPU.
struct GpuVideo {
    manager: IMFDXGIDeviceManager,
    /// Formato das texturas que o decodificador entrega (as nossas usam o mesmo, para a cópia ser válida).
    format: DXGI_FORMAT,
}

pub struct VideoWallpaper {
    name: String,
    _path: PathBuf,
    width: u32,
    height: u32,
    frame_interval: Duration,
    last_frame_time: RefCell<Instant>,
    /// Já chegou algum quadro (o `snapshot_rgba` só tem o que mostrar depois disso).
    has_frame: Cell<bool>,
    /// `Some` = decodificação na GPU; `None` = caminho por CPU (reserva quando o sistema ou o vídeo não permitem a GPU).
    gpu: Option<GpuVideo>,
    /// Trocado por um novo leitor quando o rebobinar falha ou o vídeo trava (ver `advance_frame`).
    reader: RefCell<IMFSourceReader>,
    /// Último instante em que um quadro novo chegou à textura (vigia contra travamento).
    last_decoded: Cell<Instant>,
    /// Quantas vezes o vídeo voltou ao começo (só para o log).
    loops: Cell<u32>,
    /// Duas texturas: a do quadro atual (`prim`) e a da cópia do começo que entra no fim do loop.
    textures: [ID3D11Texture2D; 2],
    srvs: [ID3D11ShaderResourceView; 2],
    prim: Cell<usize>,
    /// Segundo leitor, posicionado no começo, que roda junto com o fim do vídeo durante o fade.
    secondary: RefCell<Option<IMFSourceReader>>,
    secondary_started: Cell<bool>,
    /// Duração do vídeo e do fade, em unidades de 100 ns (fade 0 = loop com corte, para vídeos muito curtos).
    duration: i64,
    fade_len: i64,
    /// 0 = só o quadro atual, 1 = só a cópia do começo.
    blend: Cell<f32>,
    sampler: ID3D11SamplerState,
    cbuffer: ID3D11Buffer,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
}


unsafe impl Send for VideoWallpaper {}

/// Abre o arquivo no Media Foundation com saída RGB32 (decodificação por hardware quando o sistema oferece).
fn open_reader(path: &std::path::Path, manager: Option<&IMFDXGIDeviceManager>) -> Result<IMFSourceReader> {
    unsafe {
        let mut attributes: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attributes, 4)?;
        if let Some(ref attr) = attributes {
            let _ = attr.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
            let _ = attr.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1);
            // Com o gerenciador de dispositivo o Media Foundation decodifica (DXVA) e converte a cor na GPU; sem ele,
            // tudo roda em software na CPU, mesmo com `ENABLE_HARDWARE_TRANSFORMS`.
            if let Some(m) = manager {
                let _ = attr.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, m);
            }
        }
        let hpath = HSTRING::from(path.to_str().unwrap_or_default());
        let reader: IMFSourceReader = MFCreateSourceReaderFromURL(&hpath, attributes.as_ref())?;

        // Configura saída de vídeo para RGB32 descompactado
        let partial_type = MFCreateMediaType()?;
        partial_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        partial_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader.SetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, None, &partial_type)?;
        Ok(reader)
    }
}

/// A textura D3D11 por trás de um buffer do Media Foundation (`None` se o buffer não for uma textura).
///
/// # Safety
/// `dxgi` precisa ser um buffer válido; o ponteiro devolvido por `GetResource` já vem com uma referência, que a
/// `ID3D11Texture2D` passa a possuir (e liberar ao sair de escopo).
unsafe fn dxgi_texture(dxgi: &IMFDXGIBuffer) -> Option<ID3D11Texture2D> {
    unsafe {
        let mut raw: *mut std::ffi::c_void = std::ptr::null_mut();
        dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw).ok()?;
        if raw.is_null() { None } else { Some(ID3D11Texture2D::from_raw(raw)) }
    }
}

/// Tenta o caminho por GPU: abre o arquivo com o gerenciador de dispositivo e confere se o primeiro quadro chega como
/// textura D3D11. `None` (vídeo que a GPU não decodifica, driver sem suporte...) manda o vídeo para o caminho por CPU.
fn probe_gpu(device: &ID3D11Device, path: &std::path::Path) -> Option<GpuVideo> {
    unsafe {
        let mut token = 0u32;
        let mut manager: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager).ok()?;
        let manager = manager?;
        manager.ResetDevice(device, token).ok()?;
        let reader = open_reader(path, Some(&manager)).ok()?;
        for _ in 0..16 {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            reader.ReadSample(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0, None, Some(&mut flags), None, Some(&mut sample)).ok()?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return None;
            }
            let Some(sample) = sample else { continue };
            let buffer = sample.GetBufferByIndex(0).ok()?;
            let dxgi: IMFDXGIBuffer = buffer.cast().ok()?;
            let texture = dxgi_texture(&dxgi)?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            return Some(GpuVideo { manager, format: desc.Format });
        }
        None
    }
}

/// Sem quadro novo por tanto tempo, o leitor é considerado travado e reaberto.
const STALL_LIMIT: Duration = Duration::from_secs(2);
/// Quanto do fim do vídeo se mistura com o começo (100 ns): 1,5 s. Em vídeos curtos, no máximo 1/4 da duração.
const CROSSFADE: i64 = 15_000_000;
/// Abaixo disso (3 s) o fade comeria o vídeo todo e o loop volta ao corte simples.
const MIN_LOOP_FOR_FADE: i64 = 30_000_000;
/// O leitor da cópia do começo é aberto um pouco antes, para a abertura não pesar no instante do fade.
const WARMUP: i64 = 10_000_000;

/// Resultado de ler um quadro de um leitor.
enum Read {
    Frame(i64),
    End,
    Gap,
    Failed,
}

impl VideoWallpaper {
    /// Volta ao começo para o loop. O tempo é um `VT_I8` em unidades de 100 ns (um `PROPVARIANT` vazio, como era
    /// antes, só funciona em alguns decodificadores e deixava o vídeo parado depois de poucos loops).
    /// Se o rebobinar falhar, reabre o arquivo do zero.
    fn rewind(&self) {
        self.loops.set(self.loops.get() + 1);
        tracing::debug!(video = %self.name, loop_count = self.loops.get(), "Vídeo voltou ao começo");
        let zero = PROPVARIANT::from(0i64);
        let ok = unsafe { self.reader.borrow().SetCurrentPosition(&GUID::zeroed(), &zero).is_ok() };
        if !ok {
            self.reopen();
        }
    }

    /// Recria o leitor do arquivo (último recurso: libera o decodificador que travou).
    fn reopen(&self) {
        match open_reader(&self._path, self.gpu.as_ref().map(|g| &g.manager)) {
            Ok(r) => {
                info!(video = %self.name, "Leitor de vídeo reaberto");
                *self.reader.borrow_mut() = r;
                self.last_decoded.set(Instant::now());
            }
            Err(e) => error!(video = %self.name, error = %e, "Não consegui reabrir o vídeo"),
        }
    }

    /// Inicializa a reprodução de vídeo acelerada por GPU a partir de arquivo de mídia.
    pub fn from_file(device: &ID3D11Device, path: PathBuf) -> Result<Self> {
        Self::open(device, path, true)
    }

    /// `allow_gpu = false` força o caminho por CPU (os testes comparam os dois).
    fn open(device: &ID3D11Device, path: PathBuf, allow_gpu: bool) -> Result<Self> {
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("video")
            .to_string();

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)?;

            // GPU primeiro; se o sistema, o driver ou o vídeo não permitirem, segue pelo caminho por CPU (que sempre funcionou).
            let gpu = if allow_gpu { probe_gpu(device, &path) } else { None };
            let reader = open_reader(&path, gpu.as_ref().map(|g| &g.manager))?;

            // Lê as dimensões e taxa de quadros (FPS) do fluxo de vídeo
            let current_type =
                reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)?;
            let frame_size = current_type.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let width = (frame_size >> 32) as u32;
            let height = (frame_size & 0xFFFFFFFF) as u32;

            let fps = match current_type.GetUINT64(&MF_MT_FRAME_RATE) {
                Ok(rate) => {
                    let num = (rate >> 32) as f64;
                    let den = (rate & 0xFFFFFFFF) as f64;
                    if den > 0.0 {
                        (num / den).clamp(1.0, 120.0)
                    } else {
                        30.0
                    }
                }
                Err(_) => 30.0,
            };

            let frame_interval = Duration::from_secs_f64(1.0 / fps);

            // Duração para o loop sem corte: o fim se mistura com o começo durante `CROSSFADE`.
            let duration = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .ok()
                .and_then(|v| u64::try_from(&v).ok())
                .and_then(|d| i64::try_from(d).ok())
                .unwrap_or(0);
            let fade_len = if duration >= MIN_LOOP_FOR_FADE { CROSSFADE.min(duration / 4) } else { 0 };

            // Cria textura D3D11 dinâmica para receber os quadros decodificados
            let tex_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                // GPU: o destino de uma cópia GPU para GPU precisa ser `DEFAULT` e ter o formato do quadro decodificado;
                // CPU: `DYNAMIC`, que o motor preenche linha a linha.
                Format: gpu.as_ref().map_or(DXGI_FORMAT_B8G8R8A8_UNORM, |g| g.format),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: if gpu.is_some() { D3D11_USAGE_DEFAULT } else { D3D11_USAGE_DYNAMIC },
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: if gpu.is_some() { 0 } else { D3D11_CPU_ACCESS_WRITE.0 as u32 },
                MiscFlags: 0,
            };

            let make_tex = || -> Result<(ID3D11Texture2D, ID3D11ShaderResourceView)> {
                let mut texture = None;
                device.CreateTexture2D(&tex_desc, None, Some(&mut texture))?;
                let texture = texture.unwrap();
                let mut srv = None;
                device.CreateShaderResourceView(&texture, None, Some(&mut srv))?;
                Ok((texture, srv.unwrap()))
            };
            let (tex0, srv0) = make_tex()?;
            let (tex1, srv1) = make_tex()?;

            let sampler_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MinLOD: 0.0,
                MaxLOD: D3D11_FLOAT32_MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&sampler_desc, Some(&mut sampler))?;
            let sampler = sampler.unwrap();

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: 16,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut cbuffer = None;
            device.CreateBuffer(&cb_desc, None, Some(&mut cbuffer))?;
            let cbuffer = cbuffer.unwrap();

            // Compila shaders do pipeline de textura
            let vs_blob = compile_hlsl(VIDEO_HLSL, "video_vs", s!("vs_main"), s!("vs_5_0"))?;
            let ps_blob = compile_hlsl(VIDEO_HLSL, "video_ps", s!("ps_main"), s!("ps_5_0"))?;

            let mut vs = None;
            let mut ps = None;
            device.CreateVertexShader(blob_bytes(&vs_blob), None, Some(&mut vs))?;
            device.CreatePixelShader(blob_bytes(&ps_blob), None, Some(&mut ps))?;

            info!(
                name = %name,
                width = width,
                height = height,
                fps = format!("{:.1}", fps),
                gpu_decode = gpu.is_some(),
                "Wallpaper de vídeo inicializado com sucesso via Media Foundation"
            );

            Ok(Self {
                name,
                _path: path,
                width,
                height,
                frame_interval,
                last_frame_time: RefCell::new(Instant::now() - frame_interval),
                has_frame: Cell::new(false),
                gpu,
                reader: RefCell::new(reader),
                last_decoded: Cell::new(Instant::now()),
                loops: Cell::new(0),
                textures: [tex0, tex1],
                srvs: [srv0, srv1],
                prim: Cell::new(0),
                secondary: RefCell::new(None),
                secondary_started: Cell::new(false),
                duration,
                fade_len,
                blend: Cell::new(0.0),
                sampler,
                cbuffer,
                vs: vs.unwrap(),
                ps: ps.unwrap(),
            })
        }
    }

    /// Lê um quadro de `reader` e o grava em `textures[idx]`. Só o quadro principal vira "último quadro" do snapshot.
    fn read_into(&self, reader: &IMFSourceReader, idx: usize, context: &ID3D11DeviceContext, keep: bool) -> Read {
        unsafe {
            let mut flags = 0u32;
            let mut timestamp = 0i64;
            let mut sample: Option<IMFSample> = None;
            let hr = reader.ReadSample(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                0,
                None,
                Some(&mut flags),
                Some(&mut timestamp),
                Some(&mut sample),
            );
            if hr.is_err() {
                return Read::Failed;
            }
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                return Read::End;
            }
            let Some(sample) = sample else { return Read::Gap };

            if self.gpu.is_some() {
                // Quadro já é uma textura D3D11 (decodificada e convertida na GPU): copia GPU para GPU, sem tocar a CPU.
                let Ok(buffer) = sample.GetBufferByIndex(0) else { return Read::Gap };
                let Ok(dxgi) = buffer.cast::<IMFDXGIBuffer>() else { return Read::Gap };
                let Some(source) = dxgi_texture(&dxgi) else { return Read::Gap };
                let area = D3D11_BOX { left: 0, top: 0, front: 0, right: self.width, bottom: self.height, back: 1 };
                context.CopySubresourceRegion(&self.textures[idx], 0, 0, 0, 0, &source, dxgi.GetSubresourceIndex().unwrap_or(0), Some(&area));
                if keep {
                    self.has_frame.set(true);
                }
                return Read::Frame(timestamp);
            }

            if let Ok(buffer) = sample.ConvertToContiguousBuffer() {
                let mut ptr = std::ptr::null_mut();
                let mut max_len = 0u32;
                let mut cur_len = 0u32;
                if buffer.Lock(&mut ptr, Some(&mut max_len), Some(&mut cur_len)).is_ok() {
                    let row_pitch = (self.width * 4) as usize;
                    let src_slice = std::slice::from_raw_parts(ptr, cur_len as usize);
                    if keep {
                        self.has_frame.set(true);
                    }
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    if context.Map(&self.textures[idx], 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)).is_ok() {
                        let dst_ptr = mapped.pData as *mut u8;
                        for y in 0..self.height {
                            let src_offset = (y as usize) * row_pitch;
                            let dst_offset = (y as usize) * (mapped.RowPitch as usize);
                            if src_offset + row_pitch <= src_slice.len() {
                                std::ptr::copy_nonoverlapping(src_slice.as_ptr().add(src_offset), dst_ptr.add(dst_offset), row_pitch);
                            }
                        }
                        context.Unmap(&self.textures[idx], 0);
                    }
                    let _ = buffer.Unlock();
                }
            }
            Read::Frame(timestamp)
        }
    }

    /// Atualiza o próximo quadro de vídeo se o intervalo de tempo tiver decorrido.
    fn advance_frame(&self, context: &ID3D11DeviceContext) {
        let now = Instant::now();
        {
            let mut last_time = self.last_frame_time.borrow_mut();
            if now.duration_since(*last_time) < self.frame_interval {
                return;
            }
            *last_time = now;
        }

        let read = {
            let reader = self.reader.borrow();
            self.read_into(&reader, self.prim.get(), context, true)
        };
        match read {
            Read::Failed => {
                // Leitor em estado ruim (acontece depois de seeks em alguns decodificadores): recomeça do zero.
                self.drop_secondary();
                self.reopen();
            }
            Read::End => self.finish_loop(),
            Read::Gap => {
                // Sem quadro agora (gap do fluxo, troca de tipo): não é o fim. Se isto durar, o vigia reabre.
                if self.last_decoded.get().elapsed() > STALL_LIMIT {
                    self.reopen();
                }
            }
            Read::Frame(ts) => {
                self.last_decoded.set(now);
                self.update_overlap(ts, context);
            }
        }
    }

    /// Desenha o quadro atual (e o da mistura do loop) em `rtv`. Separado do `render` para poder ser testado sem swapchain.
    fn draw(&self, context: &ID3D11DeviceContext, rtv: &ID3D11RenderTargetView, width: u32, height: u32, constants: ShaderConstants) {
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if context.Map(&self.cbuffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)).is_ok() {
                let mut fade = constants.fade;
                fade[1] = self.blend.get();
                *(mapped.pData as *mut [f32; 4]) = fade;
                context.Unmap(&self.cbuffer, 0);
            }

            let viewport = D3D11_VIEWPORT {
                Width: width as f32,
                Height: height as f32,
                MaxDepth: 1.0,
                ..Default::default()
            };

            context.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            context.RSSetViewports(Some(&[viewport]));
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.vs, None);
            context.PSSetShader(&self.ps, None);
            context.PSSetConstantBuffers(0, Some(&[Some(self.cbuffer.clone())]));
            let prim = self.prim.get();
            context.PSSetShaderResources(0, Some(&[Some(self.srvs[prim].clone()), Some(self.srvs[1 - prim].clone())]));
            context.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));

            context.Draw(3, 0);
        }
    }

    fn drop_secondary(&self) {
        *self.secondary.borrow_mut() = None;
        self.secondary_started.set(false);
        self.blend.set(0.0);
    }

    /// No fim do vídeo, a cópia do começo (se já estava rodando) vira o vídeo principal sem corte; senão, rebobina.
    fn finish_loop(&self) {
        let sec = self.secondary.borrow_mut().take();
        match sec {
            Some(next) if self.secondary_started.get() => {
                self.loops.set(self.loops.get() + 1);
                tracing::debug!(video = %self.name, loop_count = self.loops.get(), "Loop sem corte (fade)");
                *self.reader.borrow_mut() = next;
                self.prim.set(1 - self.prim.get());
                self.secondary_started.set(false);
                self.blend.set(0.0);
            }
            _ => {
                self.drop_secondary();
                self.rewind();
            }
        }
    }

    /// Nos últimos instantes do vídeo, roda uma cópia do começo e mistura as duas (loop que não parece loop).
    fn update_overlap(&self, ts: i64, context: &ID3D11DeviceContext) {
        if self.fade_len == 0 {
            return;
        }
        let start = self.duration - self.fade_len;
        if ts >= start - WARMUP
            && self.secondary.borrow().is_none()
            && let Ok(r) = open_reader(&self._path, self.gpu.as_ref().map(|g| &g.manager))
        {
            *self.secondary.borrow_mut() = Some(r);
            self.secondary_started.set(false);
        }
        if ts < start {
            return;
        }
        let sec_idx = 1 - self.prim.get();
        let res = self.secondary.borrow().as_ref().map(|r| self.read_into(r, sec_idx, context, false));
        match res {
            Some(Read::Frame(_)) => {
                self.secondary_started.set(true);
                let a = ((ts - start) as f32 / self.fade_len as f32).clamp(0.0, 1.0);
                self.blend.set(a * a * (3.0 - 2.0 * a));
            }
            Some(Read::Gap) | None => {}
            Some(_) => self.drop_secondary(),   // a cópia falhou: o fim cai no loop com corte
        }
    }
}

impl Wallpaper for VideoWallpaper {
    fn name(&self) -> &str {
        &self.name
    }

    fn supports_fade(&self) -> bool {
        true
    }

    /// O quadro atual lido da textura sob demanda (antes, todo quadro era copiado para a CPU só para o caso de alguém pedir
    /// uma captura, o que custava uma cópia inteira por quadro).
    fn snapshot_rgba(&self) -> Option<(u32, u32, Vec<u8>)> {
        if !self.has_frame.get() {
            return None;
        }
        unsafe {
            let texture = &self.textures[self.prim.get()];
            let device = texture.GetDevice().ok()?;
            let context = device.GetImmediateContext().ok()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            let staging_desc = D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0, ..desc };
            let mut staging = None;
            device.CreateTexture2D(&staging_desc, None, Some(&mut staging)).ok()?;
            let staging = staging?;
            context.CopyResource(&staging, texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).ok()?;
            let row = (self.width * 4) as usize;
            let mut rgba = vec![0u8; row * self.height as usize];
            for y in 0..self.height as usize {
                let src = std::slice::from_raw_parts((mapped.pData as *const u8).add(y * mapped.RowPitch as usize), row);
                rgba[y * row..(y + 1) * row].copy_from_slice(src);
            }
            context.Unmap(&staging, 0);
            for px in rgba.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
                px[3] = 255;
            }
            Some((self.width, self.height, rgba))
        }
    }

    fn render(
        &self,
        context: &ID3D11DeviceContext,
        surface: &RenderSurface,
        constants: ShaderConstants,
    ) -> Result<()> {
        self.advance_frame(context);
        self.draw(context, &surface.rtv, surface.width, surface.height, constants);
        unsafe {
            surface
                .swap_chain
                .Present(0, windows::Win32::Graphics::Dxgi::DXGI_PRESENT(0))
                .ok()
        }
    }

    fn check_reload(&mut self, _device: &ID3D11Device) -> Result<bool> {
        Ok(false)
    }
}

fn compile_hlsl(code: &str, name: &str, entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let mut blob = None;
    let mut errors = None;
    let source_name = std::ffi::CString::new(name).unwrap_or_default();

    let result = unsafe {
        D3DCompile(
            code.as_ptr() as *const _,
            code.len(),
            PCSTR(source_name.as_ptr() as *const _),
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut blob,
            Some(&mut errors),
        )
    };
    if let Err(e) = result {
        let msg = errors
            .map(|b| String::from_utf8_lossy(blob_bytes(&b)).into_owned())
            .unwrap_or_default();
        error!(shader = %name, error = %msg, "Falha na compilação do shader HLSL de vídeo");
        return Err(Error::new(
            e.code(),
            format!("falha ao compilar shader de vídeo {name}: {msg}"),
        ));
    }
    blob.ok_or_else(|| Error::new(E_FAIL, "D3DCompile não retornou código"))
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PresentMode;
    use crate::render::gpu::GpuContext;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    fn cpu_100ns() -> u64 {
        let (mut c, mut e, mut k, mut u) = Default::default();
        let _ = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
        let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
        ft(k) + ft(u)
    }

    /// Avança um quadro sem esperar o relógio (o `advance_frame` normal só anda no ritmo do vídeo).
    fn step(wp: &VideoWallpaper, context: &ID3D11DeviceContext) {
        *wp.last_frame_time.borrow_mut() = Instant::now() - wp.frame_interval * 2;
        wp.advance_frame(context);
    }

    /// Vídeo sintético de 4 s (320x180, 30 fps, H.264): longo o bastante para atravessar o fim, o loop e o fade.
    const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/test/testsrc_320x180.mp4");

    /// Decodifica até o quadro com `timestamp >= target` (assim GPU e CPU param no mesmo quadro).
    fn decode_until(wp: &VideoWallpaper, context: &ID3D11DeviceContext, target: i64) {
        for _ in 0..300 {
            let read = wp.read_into(&wp.reader.borrow(), wp.prim.get(), context, true);
            match read {
                Read::Frame(ts) if ts >= target => return,
                Read::End | Read::Failed => panic!("o vídeo acabou ou falhou antes do quadro pedido"),
                _ => {}
            }
        }
        panic!("o quadro pedido não chegou");
    }

    #[test]
    fn gpu_and_cpu_decoding_show_the_same_picture() {
        let gpu_ctx = GpuContext::new(PresentMode::Hwnd).expect("GPU");
        let (device, context) = (&gpu_ctx.device, &gpu_ctx.context);
        let gpu = VideoWallpaper::open(device, FIXTURE.into(), true).expect("vídeo (caminho preferido)");
        let cpu = VideoWallpaper::open(device, FIXTURE.into(), false).expect("vídeo (CPU)");
        assert!(cpu.gpu.is_none(), "forçar o CPU tem de valer");
        eprintln!("decodificação na GPU: {}", gpu.gpu.is_some());

        let target = 12 * 333_333;
        decode_until(&gpu, context, target);
        decode_until(&cpu, context, target);
        let (w, h, a) = gpu.snapshot_rgba().expect("quadro do caminho preferido");
        let (w2, h2, b) = cpu.snapshot_rgba().expect("quadro da CPU");
        assert_eq!((w, h, w2, h2), (320, 180, 320, 180));

        // A imagem tem de ter conteúdo (não é preta nem uniforme) e o alfa tem de ser opaco.
        let distinct: std::collections::HashSet<[u8; 3]> = b.as_chunks::<4>().0.iter().map(|p| [p[0], p[1], p[2]]).collect();
        assert!(distinct.len() > 50, "o quadro da CPU deveria ter muitas cores: {}", distinct.len());
        assert!(a.as_chunks::<4>().0.iter().all(|p| p[3] == 255) && b.as_chunks::<4>().0.iter().all(|p| p[3] == 255));

        // Os dois caminhos mostram a mesma imagem: diferença média por canal pequena (matriz de cor e arredondamento).
        let mean = a.iter().zip(&b).map(|(x, y)| (*x as i32 - *y as i32).abs() as f64).sum::<f64>() / a.len() as f64;
        let worst = a.iter().zip(&b).map(|(x, y)| (*x as i32 - *y as i32).unsigned_abs()).max().unwrap_or(0);
        eprintln!("diferença média por canal: {mean:.2} (pior pixel: {worst})");
        {
            // Diagnóstico: um viés de cor sistemático (matriz BT.601/709, faixa limitada/total) apareceria na média COM sinal.
            let px = a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0);
            let n = (w * h) as f64;
            let bias: Vec<f64> = (0..3).map(|c| px.clone().map(|(x, y)| x[c] as f64 - y[c] as f64).sum::<f64>() / n).collect();
            assert!(bias.iter().all(|b| b.abs() < 3.0), "cor com viés entre GPU e CPU (matriz ou faixa de cor?): {bias:?}");
            let big = px.clone().filter(|(x, y)| (0..3).any(|c| (x[c] as i32 - y[c] as i32).abs() > 24)).count();
            eprintln!("viés (R,G,B) GPU - CPU: {:.2} {:.2} {:.2}; pixels com diferença > 24: {:.1}%", bias[0], bias[1], bias[2], 100.0 * big as f64 / n);
            // Alinhamento: a diferença mínima tem de estar sem deslocamento (um corte errado de borda a deslocaria).
            let mut shifts: Vec<((i32, i32), f64)> = Vec::new();
            for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1), (0, 0)] {
                let mut sum = 0u64;
                let mut cnt = 0u64;
                for y in 2..(h as i32 - 2) {
                    for x in 2..(w as i32 - 2) {
                        let i = ((y * w as i32 + x) * 4) as usize;
                        let j = (((y + dy) * w as i32 + (x + dx)) * 4) as usize;
                        for c in 0..3 {
                            sum += (a[j + c] as i32 - b[i + c] as i32).unsigned_abs() as u64;
                        }
                        cnt += 3;
                    }
                }
                shifts.push(((dx, dy), sum as f64 / cnt as f64));
            }
            let still = shifts.iter().find(|(d, _)| *d == (0, 0)).map(|(_, m)| *m).unwrap();
            eprintln!("diferença sem deslocamento {still:.2}; com deslocamento de 1 pixel: {:?}", shifts.iter().filter(|(d, _)| *d != (0, 0)).map(|(_, m)| format!("{m:.2}")).collect::<Vec<_>>());
            assert!(shifts.iter().all(|(_, m)| *m >= still), "o quadro da GPU está deslocado em relação ao da CPU: {shifts:?}");
            let (mut r1, mut g1, mut b1, mut r2, mut g2, mut b2) = (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
            for (x, y) in px { r1 += x[0] as u64; g1 += x[1] as u64; b1 += x[2] as u64; r2 += y[0] as u64; g2 += y[1] as u64; b2 += y[2] as u64; }
            eprintln!("média GPU RGB: {:.1} {:.1} {:.1} | média CPU RGB: {:.1} {:.1} {:.1}", r1 as f64 / n, g1 as f64 / n, b1 as f64 / n, r2 as f64 / n, g2 as f64 / n, b2 as f64 / n);
        }
        assert!(mean < 6.0, "GPU e CPU mostram imagens diferentes (média {mean:.2})");
    }

    /// Desenha o quadro atual de `wp` pelo shader de verdade num alvo offscreen (`w`x`h`) e devolve os pixels RGBA.
    fn draw_offscreen(wp: &VideoWallpaper, gpu: &GpuContext, w: u32, h: u32) -> Vec<u8> {
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                ..Default::default()
            };
            let mut target = None;
            gpu.device.CreateTexture2D(&desc, None, Some(&mut target)).unwrap();
            let target = target.unwrap();
            let mut rtv = None;
            gpu.device.CreateRenderTargetView(&target, None, Some(&mut rtv)).unwrap();
            wp.draw(&gpu.context, &rtv.unwrap(), w, h, ShaderConstants::default());

            let staging_desc = D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..desc };
            let mut staging = None;
            gpu.device.CreateTexture2D(&staging_desc, None, Some(&mut staging)).unwrap();
            let staging = staging.unwrap();
            gpu.context.CopyResource(&staging, &target);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).unwrap();
            let row = (w * 4) as usize;
            let mut out = vec![0u8; row * h as usize];
            for y in 0..h as usize {
                let src = std::slice::from_raw_parts((mapped.pData as *const u8).add(y * mapped.RowPitch as usize), row);
                out[y * row..(y + 1) * row].copy_from_slice(src);
            }
            gpu.context.Unmap(&staging, 0);
            for px in out.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
            out
        }
    }

    #[test]
    fn the_shader_draws_the_decoded_frame_in_both_paths() {
        let gpu = GpuContext::new(PresentMode::Hwnd).expect("GPU");
        for allow_gpu in [true, false] {
            let wp = VideoWallpaper::open(&gpu.device, FIXTURE.into(), allow_gpu).expect("vídeo");
            decode_until(&wp, &gpu.context, 10 * 333_333);
            let (w, h, frame) = wp.snapshot_rgba().expect("quadro");
            let drawn = draw_offscreen(&wp, &gpu, w, h);
            // 1:1 pelo mesmo shader da tela: tem de bater com a textura (filtro linear em texel exato, só arredondamento).
            let mean = drawn.as_chunks::<4>().0.iter().zip(frame.as_chunks::<4>().0).map(|(a, b)| (0..3).map(|c| (a[c] as i32 - b[c] as i32).abs() as f64).sum::<f64>()).sum::<f64>() / (w * h * 3) as f64;
            assert!(mean < 1.5, "caminho {} (gpu={allow_gpu}): o shader não reproduz o quadro, diferença média {mean:.2}", if allow_gpu { "preferido" } else { "CPU" });
            assert!(drawn.as_chunks::<4>().0.iter().any(|p| p[0] > 64), "quadro desenhado ficou preto");
        }
    }

    #[test]
    fn playback_survives_the_end_the_loop_and_the_fade() {
        let gpu = GpuContext::new(PresentMode::Hwnd).expect("GPU");
        let wp = VideoWallpaper::from_file(&gpu.device, FIXTURE.into()).expect("vídeo");
        // 4 s a 30 fps = 120 quadros; 260 passos atravessam o fim e voltam ao começo mais de uma vez.
        let mut frames = 0;
        for _ in 0..260 {
            *wp.last_frame_time.borrow_mut() = Instant::now() - wp.frame_interval * 2;
            let before = wp.last_decoded.get();
            wp.advance_frame(&gpu.context);
            if wp.last_decoded.get() > before {
                frames += 1;
            }
        }
        assert!(wp.loops.get() >= 1, "o vídeo deveria ter dado a volta (voltas: {})", wp.loops.get());
        assert!(frames > 200, "quase todo passo deveria entregar um quadro: {frames}");
        assert!(wp.snapshot_rgba().is_some());
    }

    /// Mede o custo de decodificar e levar cada quadro até a textura (o trecho que o caminho sem cópia muda).
    /// Não roda no `cargo test` normal: precisa de um arquivo de vídeo e da GPU.
    ///
    /// `INAE_BENCH_VIDEO=<arquivo> cargo test video_decode_bench -- --ignored --nocapture`
    #[test]
    #[ignore = "mede com um vídeo seu: INAE_BENCH_VIDEO=<arquivo> cargo test video_decode_bench -- --ignored --nocapture"]
    fn video_decode_bench() {
        let path = std::env::var("INAE_BENCH_VIDEO").expect("defina INAE_BENCH_VIDEO com o caminho de um vídeo");
        let gpu = GpuContext::new(PresentMode::Hwnd).expect("GPU");
        let wp = VideoWallpaper::from_file(&gpu.device, path.clone().into()).expect("vídeo");
        for _ in 0..20 {
            step(&wp, &gpu.context);
        }
        let n = 150;
        let (t0, c0) = (Instant::now(), cpu_100ns());
        for _ in 0..n {
            step(&wp, &gpu.context);
        }
        unsafe { gpu.context.Flush() };
        let wall = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
        let cpu = (cpu_100ns() - c0) as f64 / 10_000.0 / n as f64;
        println!(
            "BENCH {} ({}x{}): {:.2} ms de relógio e {:.2} ms de CPU por quadro; a 30 fps isso é {:.1}% de um núcleo",
            std::path::Path::new(&path).file_name().and_then(|s| s.to_str()).unwrap_or("?"),
            wp.width,
            wp.height,
            wall,
            cpu,
            cpu * 30.0 / 10.0
        );
    }
}
