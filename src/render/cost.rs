//! Custo de um shader por quadro, medido na GPU **antes** de ele ir para a tela.
//!
//! Um shader que compila mas leva segundos por quadro faz o Windows reiniciar o driver gráfico (TDR: a tela pisca e
//! outros programas sofrem junto); o compilador isolado não protege disso, porque o problema só aparece ao executar. A
//! medição desenha o shader em resoluções minúsculas e crescentes, mede o tempo real com consultas de timestamp da GPU e
//! projeta o custo para a tela; o que passar de [`REFUSE_MS`] não é aplicado. Só sobe de resolução quando o próximo
//! degrau ainda cabe folgado, então o próprio teste não vira o problema.

use tracing::{debug, warn};
use windows::{
    Win32::Graphics::Direct3D::*, Win32::Graphics::Direct3D11::*, Win32::Graphics::Dxgi::Common::*, core::*,
};

use super::offscreen::GpuTimer;
use super::params::ParamSpec;
use super::pipeline::{ShaderConstants, ShaderPipeline};

/// Código de erro dos shaders recusados por serem pesados demais (HRESULT de cliente, bit 29 ligado).
pub const TOO_HEAVY: HRESULT = HRESULT(0xA000_0C01_u32 as i32);

/// Tela de referência do limite: 4K, a maior que um monitor comum tem.
const REFERENCE_PIXELS: f64 = 3840.0 * 2160.0;
/// Tela de referência do aviso de lentidão: 1080p.
const FHD_PIXELS: f64 = 1920.0 * 1080.0;
/// Acima disto por quadro (em 4K) o shader é recusado: metade do prazo de 2 s do TDR, com folga para uma GPU ocupada.
pub const REFUSE_MS: f64 = 1000.0;
/// Taxa de quadros usada para dizer se um shader é "lento" (não sustenta isso em 1080p).
pub const TARGET_FPS: u32 = 30;

thread_local! {
    /// Motivo da última recusa nesta thread. Quem monta a mensagem de erro para o usuário (o `build` do gerenciador de
    /// wallpapers descarta o `Err` original) lê aqui, em vez de mostrar um "não consegui carregar" genérico.
    static LAST_REFUSAL: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Pega (e limpa) o motivo da última recusa desta thread.
pub fn take_refusal() -> Option<String> {
    LAST_REFUSAL.with(|r| r.borrow_mut().take())
}

/// Degraus de resolução do teste; cada um tem 16 vezes os pixels do anterior.
const STEPS: [(u32, u32); 3] = [(16, 9), (64, 36), (256, 144)];
/// Só sobe para o próximo degrau (16x mais pixels) se o tempo previsto dele ficar abaixo disto.
const NEXT_STEP_LIMIT_MS: f64 = 400.0;

/// Modelo linear do custo: `fixo + por_pixel * pixels` (o fixo é o custo de lançar o desenho).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cost {
    pub fixed_ms: f64,
    pub ms_per_px: f64,
}

impl Cost {
    pub fn project_ms(&self, pixels: f64) -> f64 {
        self.fixed_ms + self.ms_per_px * pixels
    }
}

/// Ajusta o modelo a medidas `(pixels, ms)`. Com uma só medida o fixo entra no custo por pixel (estimativa conservadora).
pub fn fit(samples: &[(f64, f64)]) -> Cost {
    match samples {
        [] => Cost { fixed_ms: 0.0, ms_per_px: 0.0 },
        [(p, t)] => Cost { fixed_ms: 0.0, ms_per_px: t / p },
        [first, .., last] => {
            let slope = ((last.1 - first.1) / (last.0 - first.0)).max(0.0);
            Cost { fixed_ms: (first.1 - slope * first.0).max(0.0), ms_per_px: slope }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Verdict {
    /// Cabe na taxa de quadros em 1080p.
    Fine { ms_1080p: f64 },
    /// Roda, mas não sustenta a taxa de quadros em 1080p.
    Slow { ms_1080p: f64 },
    /// Passaria de [`REFUSE_MS`] por quadro em 4K: não é aplicado.
    TooHeavy { ms_4k: f64 },
}

pub fn judge(cost: &Cost, fps: u32) -> Verdict {
    let ms_4k = cost.project_ms(REFERENCE_PIXELS);
    if ms_4k > REFUSE_MS {
        return Verdict::TooHeavy { ms_4k };
    }
    let ms_1080p = cost.project_ms(FHD_PIXELS);
    if ms_1080p > 1000.0 / fps.max(1) as f64 { Verdict::Slow { ms_1080p } } else { Verdict::Fine { ms_1080p } }
}

/// Desenha o shader uma vez (depois de um desenho de aquecimento) num alvo `w`x`h` e devolve o tempo de GPU.
fn time_draw(device: &ID3D11Device, context: &ID3D11DeviceContext, pipeline: &ShaderPipeline, timer: &GpuTimer, w: u32, h: u32, params: [f32; 8]) -> Option<f64> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let mut texture = None;
        device.CreateTexture2D(&desc, None, Some(&mut texture)).ok()?;
        let mut rtv = None;
        device.CreateRenderTargetView(&texture?, None, Some(&mut rtv)).ok()?;
        let constants = ShaderConstants { resolution: [w as f32, h as f32], time: 6.0, speed: 1.0, params, ..Default::default() };
        pipeline.update_constants(context, constants).ok()?;
        context.OMSetRenderTargets(Some(&[rtv]), None);
        context.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: w as f32, Height: h as f32, MaxDepth: 1.0, ..Default::default() }]));
        context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        context.VSSetShader(&pipeline.vs, None);
        context.PSSetShader(&pipeline.ps, None);
        context.PSSetConstantBuffers(0, Some(&[Some(pipeline.constants_buffer.clone())]));
        context.Draw(3, 0); // aquecimento: o primeiro desenho paga a preparação do driver
        timer.begin(context);
        context.Draw(3, 0);
        timer.finish(context);
        timer.read_ms(context)
    }
}

/// Mede o custo do shader com cada conjunto de parâmetros e devolve o pior (projetado para 4K). `None` se a GPU não
/// deu como medir (sem consulta de tempo, relógio disjunto...).
pub fn measure(device: &ID3D11Device, pipeline: &ShaderPipeline, param_sets: &[[f32; 8]]) -> Option<Cost> {
    unsafe {
        let context = device.GetImmediateContext().ok()?;
        let timer = GpuTimer::new(device).ok()?;
        let mut worst: Option<Cost> = None;
        for params in param_sets {
            let mut samples = Vec::new();
            for (w, h) in STEPS {
                let ms = time_draw(device, &context, pipeline, &timer, w, h, *params)?;
                samples.push(((w * h) as f64, ms));
                if ms * 16.0 > NEXT_STEP_LIMIT_MS {
                    break; // o próximo degrau já seria lento demais para arriscar
                }
            }
            let cost = fit(&samples);
            debug!(?samples, ?cost, "Custo de shader medido");
            if worst.is_none_or(|w| cost.project_ms(REFERENCE_PIXELS) > w.project_ms(REFERENCE_PIXELS)) {
                worst = Some(cost);
            }
        }
        context.OMSetRenderTargets(None, None);
        worst
    }
}

/// Mede e decide. `Ok(Some(ms))` = aceito, com o custo previsto por quadro em 1080p; `Ok(None)` = não deu para medir
/// (aceito, para não bloquear quem tem um driver sem consulta de tempo); `Err` com [`TOO_HEAVY`] = pesado demais.
/// Os parâmetros entram nos valores padrão **e** todos no máximo, porque o usuário pode arrastar os controles até lá.
pub fn guard(device: &ID3D11Device, pipeline: &ShaderPipeline, specs: &[ParamSpec], name: &str) -> Result<Option<f64>> {
    let defaults = super::params::defaults(specs);
    let at_max = super::params::resolve(specs, &specs.iter().map(|s| (s.name.clone(), s.max)).collect::<Vec<_>>());
    let sets: Vec<[f32; 8]> = if defaults == at_max { vec![defaults] } else { vec![defaults, at_max] };
    let Some(cost) = measure(device, pipeline, &sets) else {
        warn!(shader = %name, "Não deu para medir o custo do shader; aplicando sem a checagem");
        return Ok(None);
    };
    match judge(&cost, TARGET_FPS) {
        Verdict::TooHeavy { ms_4k } => {
            warn!(shader = %name, ms_4k = format!("{ms_4k:.0}"), "Shader recusado: pesado demais para a GPU");
            let message = crate::i18n::tf("rs.err_shader_heavy", &[("ms", &format!("{ms_4k:.0}"))]);
            LAST_REFUSAL.with(|r| *r.borrow_mut() = Some(message.clone()));
            Err(Error::new(TOO_HEAVY, message))
        }
        Verdict::Slow { ms_1080p } => {
            warn!(shader = %name, ms_1080p = format!("{ms_1080p:.1}"), "Shader lento: não sustenta a taxa de quadros em 1080p");
            Ok(Some(ms_1080p))
        }
        Verdict::Fine { ms_1080p } => Ok(Some(ms_1080p)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HMODULE;

    fn device() -> ID3D11Device {
        unsafe {
            let mut device = None;
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_FLAG(0), None, D3D11_SDK_VERSION, Some(&mut device), None, None).expect("GPU");
            device.unwrap()
        }
    }

    fn pipeline(device: &ID3D11Device, code: &str) -> ShaderPipeline {
        ShaderPipeline::compile(device, &crate::wallpaper::catalog::with_common(code), "teste").expect("compila")
    }

    /// Compila, mas o laço é tão longo que, numa tela 4K, leva segundos por quadro (é o que derruba o driver).
    const HEAVY: &str = "
float4 ps_main(float4 pos : SV_Position) : SV_Target
{
    float2 uv = frag_uv(pos);
    float a = uv.x;
    [loop] for (int i = 0; i < 1000000; i++) { a = sin(a * 1.7 + uv.y) * cos(a + i * 0.001); }
    return float4(a, a, a, 1.0);
}
";

    #[test]
    fn no_builtin_shader_or_template_is_refused_and_the_costs_are_sane() {
        use crate::wallpaper::catalog::{CATALOG, Kind, TEMPLATES, with_common};
        let device = device();
        let mut rows = Vec::new();
        let sources = CATALOG.iter().filter(|e| e.kind == Kind::Shader).map(|e| (e.id, e.source)).chain(TEMPLATES.iter().map(|t| (t.id, t.source)));
        for (id, source) in sources {
            let pipeline = ShaderPipeline::compile(&device, &with_common(source), id).expect("compila");
            let specs = crate::render::params::parse(source).0;
            let ms = guard(&device, &pipeline, &specs, id).unwrap_or_else(|e| panic!("{id} foi recusado: {}", e.message()));
            rows.push((id, ms));
        }
        rows.sort_by(|a, b| b.1.unwrap_or(0.0).total_cmp(&a.1.unwrap_or(0.0)));
        eprintln!("custo previsto por quadro em 1080p (ms), do mais pesado ao mais leve:");
        for (id, ms) in &rows {
            eprintln!("  {id:<16} {}", ms.map_or("n/d".to_string(), |v| format!("{v:.2}")));
        }
        let heaviest = rows.first().and_then(|r| r.1).unwrap_or(0.0);
        assert!(heaviest < 100.0, "algum shader embutido ficou perto do limite: {rows:?}");
    }

    #[test]
    fn a_heavy_shader_file_never_becomes_a_wallpaper_but_a_light_one_does() {
        use crate::wallpaper::Wallpaper;
        let device = device();
        let dir = std::env::temp_dir().join(format!("inae_cost_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (heavy, light) = (dir.join("monstro.hlsl"), dir.join("leve.hlsl"));
        std::fs::write(&heavy, HEAVY).unwrap();
        std::fs::write(&light, crate::wallpaper::manager::FALLBACK_SOURCE).unwrap();

        let _ = take_refusal();
        let err = crate::wallpaper::shader::ShaderWallpaper::from_file(&device, heavy).err().expect("o pesado é recusado");
        assert_eq!(err.code(), TOO_HEAVY);
        let reason = take_refusal().expect("o motivo fica à mão para a mensagem ao usuário");
        assert!(reason.contains("pesado demais") && reason.contains("ms"), "{reason}");
        assert!(take_refusal().is_none(), "ler o motivo o consome");

        let wp = crate::wallpaper::shader::ShaderWallpaper::from_file(&device, light).expect("o leve é aceito");
        assert!(wp.cost_ms().is_some_and(|ms| ms < 33.0), "{:?}", wp.cost_ms());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_offscreen_renderer_used_by_the_lab_and_the_ai_refuses_it_too_and_does_not_measure_twice() {
        use crate::render::offscreen::{OffscreenRenderer, preview_constants};
        let mut r = OffscreenRenderer::new().expect("GPU");
        let constants = preview_constants(64, 36, 1.0, [0.0; 4]);
        let with_common = crate::wallpaper::catalog::with_common;
        assert!(r.render("leve", &with_common(crate::wallpaper::manager::FALLBACK_SOURCE), constants).is_ok());

        let err = r.render("monstro", &with_common(HEAVY), constants).expect_err("recusado");
        assert_eq!(err.code(), TOO_HEAVY);
        // Pedir de novo devolve a mesma recusa sem medir outra vez (o resultado fica guardado por chave).
        let started = std::time::Instant::now();
        assert_eq!(r.render("monstro", &with_common(HEAVY), constants).expect_err("continua recusado").code(), TOO_HEAVY);
        assert!(started.elapsed().as_millis() < 100, "não deveria medir de novo: {:?}", started.elapsed());
        // Quem corrige o shader (mesma chave, código novo) é medido de novo e passa.
        r.forget("monstro");
        assert!(r.render("monstro", &with_common(crate::wallpaper::manager::FALLBACK_SOURCE), constants).is_ok());
    }

    #[test]
    fn the_model_is_a_line_through_the_measurements() {
        assert_eq!(fit(&[]), Cost { fixed_ms: 0.0, ms_per_px: 0.0 });
        // Uma medida só: conservador (o fixo vira custo por pixel).
        assert_eq!(fit(&[(100.0, 1.0)]).ms_per_px, 0.01);
        // Duas medidas: 0,1 ms de fixo e 0,001 ms por pixel.
        let c = fit(&[(100.0, 0.2), (1100.0, 1.2)]);
        assert!((c.ms_per_px - 0.001).abs() < 1e-9 && (c.fixed_ms - 0.1).abs() < 1e-9, "{c:?}");
        // Ruído que faria a inclinação negativa não vira custo negativo.
        let flat = fit(&[(100.0, 0.5), (1000.0, 0.4)]);
        assert!(flat.ms_per_px == 0.0 && flat.project_ms(REFERENCE_PIXELS) >= 0.0);
    }

    #[test]
    fn judging_separates_fine_slow_and_too_heavy() {
        let per_mpx = |ms_per_mpx: f64| Cost { fixed_ms: 0.0, ms_per_px: ms_per_mpx / 1e6 };
        assert!(matches!(judge(&per_mpx(2.0), 30), Verdict::Fine { .. }));
        // 1080p = 2,07 Mpx: 30 ms por Mpx = 62 ms por quadro, não sustenta 30 fps, mas em 4K = 249 ms: aceito com aviso.
        assert!(matches!(judge(&per_mpx(30.0), 30), Verdict::Slow { .. }));
        // 4K = 8,29 Mpx: 130 ms por Mpx passa de 1000 ms por quadro.
        assert!(matches!(judge(&per_mpx(130.0), 30), Verdict::TooHeavy { .. }));
        let Verdict::TooHeavy { ms_4k } = judge(&per_mpx(130.0), 30) else { unreachable!() };
        assert!((ms_4k - 130.0 * REFERENCE_PIXELS / 1e6).abs() < 1.0);
    }

    #[test]
    fn a_light_shader_is_accepted_and_a_monster_is_refused_without_hanging_the_gpu() {
        let device = device();
        let light = pipeline(&device, crate::wallpaper::manager::FALLBACK_SOURCE);
        let started = std::time::Instant::now();
        let ms = guard(&device, &light, &[], "leve").expect("o shader leve é aceito");
        eprintln!("leve: {ms:?} ms em 1080p, medido em {:?}", started.elapsed());
        assert!(ms.is_none_or(|v| v < 33.0), "o shader de reserva deveria ser leve: {ms:?}");

        let heavy = pipeline(&device, HEAVY);
        let started = std::time::Instant::now();
        let err = guard(&device, &heavy, &[], "monstro").expect_err("o shader pesado é recusado");
        eprintln!("pesado: recusado em {:?}: {}", started.elapsed(), err.message());
        assert_eq!(err.code(), TOO_HEAVY);
        assert!(started.elapsed().as_secs() < 5, "a recusa não pode levar o tempo de um quadro 4K inteiro");
    }
}
