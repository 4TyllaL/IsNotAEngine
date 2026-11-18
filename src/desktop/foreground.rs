//! Aplicativo em primeiro plano e aplicativos com janela aberta, para as regras por aplicativo.
//!
//! Só lê o nome do executável do processo dono de cada janela (`QueryFullProcessImageNameW`, com o direito mínimo
//! `PROCESS_QUERY_LIMITED_INFORMATION`); não toca no conteúdo, no título nem nos dados de nenhum programa.

use std::collections::BTreeSet;

use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PWSTR};

use crate::config::AppRulesConfig;

/// Nome do executável (minúsculo, sem pasta) do processo dono de `hwnd`. `None` se não der para saber
/// (processo protegido, já encerrado...).
fn process_name_of(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let queried = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        queried.ok()?;
        AppRulesConfig::normalize_name(&String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Executável da janela em primeiro plano agora.
pub fn foreground_process() -> Option<String> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() { None } else { process_name_of(hwnd) }
}

/// O próprio executável do app (para não oferecer o IsNotAEngine como alvo de uma regra).
fn own_exe_name() -> Option<String> {
    std::env::current_exe().ok().and_then(|p| AppRulesConfig::normalize_name(&p.to_string_lossy()))
}

unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` é o `&mut BTreeSet<String>` passado por `visible_apps`, vivo durante o EnumWindows.
    let names = unsafe { &mut *(lparam.0 as *mut BTreeSet<String>) };
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || GetWindowTextLengthW(hwnd) == 0 {
            return true.into();
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW.0 != 0 {
            return true.into();
        }
        // Janelas do shell (área de trabalho, barra de tarefas) não são "aplicativos" que alguém queira escolher.
        let mut class = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut class);
        let class = String::from_utf16_lossy(&class[..n.max(0) as usize]);
        if matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
            return true.into();
        }
    }
    if let Some(name) = process_name_of(hwnd) {
        names.insert(name);
    }
    true.into()
}

/// Aplicativos com janela visível agora (nomes de executável, sem repetir, em ordem), sem o próprio IsNotAEngine.
pub fn visible_apps() -> Vec<String> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    unsafe {
        let _ = EnumWindows(Some(collect_window), LPARAM(&mut names as *mut _ as isize));
    }
    if let Some(me) = own_exe_name() {
        names.remove(&me);
    }
    // Hosts do sistema que têm janela mas não são o aplicativo que o usuário quer escolher (o `applicationframehost.exe`,
    // por exemplo, hospeda qualquer app UWP: uma regra nele pausaria por todos eles).
    names.retain(|n| !SYSTEM_HOSTS.contains(&n.as_str()));
    names.into_iter().collect()
}

/// Executáveis de sistema que aparecem com janela mas não são sugestões úteis para uma regra.
const SYSTEM_HOSTS: [&str; 6] = [
    "applicationframehost.exe",
    "textinputhost.exe",
    "searchhost.exe",
    "startmenuexperiencehost.exe",
    "shellexperiencehost.exe",
    "lockapp.exe",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_apps_are_clean_unique_names_and_never_include_this_app() {
        // O ambiente de teste pode não ter nenhuma janela: o que vier tem de estar normalizado e sem repetição.
        let apps = visible_apps();
        eprintln!("aplicativos com janela: {apps:?}; em primeiro plano: {:?}", foreground_process());
        let unique: BTreeSet<_> = apps.iter().collect();
        assert_eq!(unique.len(), apps.len(), "sem repetidos");
        assert!(apps.iter().all(|a| !SYSTEM_HOSTS.contains(&a.as_str())), "hosts do sistema não são sugestões");
        for a in &apps {
            assert_eq!(AppRulesConfig::normalize_name(a).as_deref(), Some(a.as_str()), "{a:?} deveria já estar normalizado");
        }
        if let Some(me) = own_exe_name() {
            assert!(!apps.contains(&me), "o próprio app não pode ser oferecido");
        }
    }

    #[test]
    fn foreground_lookup_does_not_panic_and_returns_a_normalized_name() {
        if let Some(name) = foreground_process() {
            assert_eq!(AppRulesConfig::normalize_name(&name).as_deref(), Some(name.as_str()));
        }
    }

    #[test]
    fn a_window_that_does_not_exist_has_no_process() {
        assert_eq!(process_name_of(HWND::default()), None);
    }
}
