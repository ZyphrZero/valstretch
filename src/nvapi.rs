//! NVAPI 动态加载与公共初始化。
//!
//! 这里只管理 `nvapi64.dll` 生命周期和 `nvapi_QueryInterface`。具体显示配置、
//! 自定义分辨率及缩放结构由各自模块负责，避免把不同职责耦合在同一 FFI 层。

use anyhow::{anyhow, bail, Result};
use std::ffi::{c_char, c_void, CStr};

use windows::core::s;
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

pub(crate) const OK: i32 = 0;

const INITIALIZE_ID: u32 = 0x0150_E828;
const UNLOAD_ID: u32 = 0xD22B_DD7E;
const GET_DISPLAY_ID_BY_DISPLAY_NAME_ID: u32 = 0xAE45_7190;

type QueryInterfaceFn = unsafe extern "C" fn(u32) -> *mut c_void;
type InitializeFn = unsafe extern "C" fn() -> i32;
type UnloadFn = unsafe extern "C" fn() -> i32;
type GetDisplayIdByDisplayNameFn = unsafe extern "C" fn(*const c_char, *mut u32) -> i32;

/// 一个已完成 `NvAPI_Initialize` 的动态库会话。
pub(crate) struct NvApi {
    module: HMODULE,
    query_interface: QueryInterfaceFn,
    unload: Option<UnloadFn>,
    initialized: bool,
}

impl NvApi {
    pub(crate) fn load() -> Result<Self> {
        unsafe {
            let module = LoadLibraryA(s!("nvapi64.dll"))
                .map_err(|e| anyhow!("加载 nvapi64.dll 失败（可能非 NVIDIA 显卡）: {e}"))?;

            let query_interface = match GetProcAddress(module, s!("nvapi_QueryInterface")) {
                Some(proc) => std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    QueryInterfaceFn,
                >(proc),
                None => {
                    let _ = FreeLibrary(module);
                    bail!("找不到 nvapi_QueryInterface 入口");
                }
            };

            let mut session = Self {
                module,
                query_interface,
                unload: None,
                initialized: false,
            };
            session.unload = Some(std::mem::transmute::<*mut c_void, UnloadFn>(
                session.query_raw(UNLOAD_ID, "NvAPI_Unload")?,
            ));
            let initialize: InitializeFn =
                std::mem::transmute(session.query_raw(INITIALIZE_ID, "NvAPI_Initialize")?);
            let status = initialize();
            if status != OK {
                bail!("NvAPI_Initialize 返回错误码 {status}");
            }
            session.initialized = true;

            Ok(session)
        }
    }

    /// 查询一个 NVAPI 函数地址。调用方必须按所选 NVAPI SDK 的精确签名转换。
    pub(crate) fn query_raw(&self, id: u32, name: &str) -> Result<*mut c_void> {
        let address = unsafe { (self.query_interface)(id) };
        if address.is_null() {
            bail!("{name} 接口为空（ID {id:#010x}）");
        }
        Ok(address)
    }

    /// 把 `\\.\DISPLAYn` GDI 名称映射为 NVAPI display ID。
    pub(crate) fn display_id_by_name(&self, display_name: &CStr) -> Result<u32> {
        unsafe {
            let get_display_id: GetDisplayIdByDisplayNameFn = std::mem::transmute(self.query_raw(
                GET_DISPLAY_ID_BY_DISPLAY_NAME_ID,
                "NvAPI_DISP_GetDisplayIdByDisplayName",
            )?);
            let mut display_id = 0u32;
            let status = get_display_id(display_name.as_ptr(), &mut display_id);
            if status != OK {
                bail!(
                    "NvAPI_DISP_GetDisplayIdByDisplayName({}) 返回错误码 {status}",
                    display_name.to_string_lossy()
                );
            }
            Ok(display_id)
        }
    }
}

impl Drop for NvApi {
    fn drop(&mut self) {
        unsafe {
            if self.initialized {
                if let Some(unload) = self.unload {
                    let status = unload();
                    if status != OK {
                        log::warn!("NvAPI_Unload 返回错误码 {status}");
                    }
                }
            }
            let _ = FreeLibrary(self.module);
        }
    }
}
