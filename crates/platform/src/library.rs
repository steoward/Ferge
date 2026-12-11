use std::ffi::CString;

pub struct Library {
    #[cfg(windows)]
    handle: *mut winapi::shared::minwindef::HINSTANCE__,
    #[cfg(unix)]
    handle: *mut std::ffi::c_void,
}

/// UTF-16 path for the wide Win32 loader APIs.
///
/// `to_string_lossy` would replace unpaired surrogates (legal in Windows
/// paths) with U+FFFD and make the load fail or hit a different file.
#[cfg(windows)]
fn wide_path(path: &std::ffi::OsStr) -> Result<Vec<u16>, String> {
    use std::os::windows::ffi::OsStrExt;

    let mut wide: Vec<u16> = path.encode_wide().collect();
    if wide.contains(&0) {
        return Err("Library path contains an embedded NUL".to_string());
    }
    wide.push(0);
    Ok(wide)
}

impl Library {
    pub fn new(path: impl AsRef<std::ffi::OsStr>) -> Result<Self, String> {
        let path = path.as_ref();

        #[cfg(windows)]
        let handle = unsafe {
            let wide = wide_path(path)?;
            winapi::um::libloaderapi::LoadLibraryW(wide.as_ptr())
        };

        #[cfg(unix)]
        let handle = unsafe {
            use std::os::unix::ffi::OsStrExt;
            let c_path = CString::new(path.as_bytes()).map_err(|e| e.to_string())?;
            libc::dlopen(c_path.as_ptr(), libc::RTLD_NOW)
        };

        if handle.is_null() {
            return Err(format!("Failed to load library: {}", path.to_string_lossy()));
        }

        Ok(Self { handle })
    }

    /// Resolves `name` to a pointer-sized value (a function pointer or a
    /// static).
    ///
    /// The resolved address is only valid while this `Library` is alive.
    ///
    /// # Safety
    ///
    /// `T` must be a type that is valid to reinterpret from a raw address of
    /// exactly pointer size: a function pointer, a raw pointer, a reference
    /// (`&T`/`&mut T`), or a transparent wrapper around one. It must never be a
    /// type with a `Drop` impl or one whose validity invariant the address does
    /// not satisfy (for example `Box<T>`, or a `&mut T` that aliases another
    /// live reference). The caller also guarantees the symbol really has the
    /// signature `T` describes and outlives every use of the returned value.
    ///
    /// ```compile_fail
    /// let library = ow_platform::Library::new("kernel32.dll").unwrap();
    /// let _symbol: usize = library.get_symbol("GetCurrentProcessId").unwrap();
    /// ```
    pub unsafe fn get_symbol<T>(&self, name: impl AsRef<std::ffi::OsStr>) -> Result<T, String> {
        // `transmute_copy` reads `size_of::<T>()` bytes from a pointer-sized
        // address; a larger T would read past it (UB).
        if std::mem::size_of::<T>() != std::mem::size_of::<*const std::ffi::c_void>() {
            return Err(format!(
                "Symbol type is {} bytes but an address is {} bytes",
                std::mem::size_of::<T>(),
                std::mem::size_of::<*const std::ffi::c_void>()
            ));
        }

        let name_str = name.as_ref().to_string_lossy();
        let c_name = CString::new(name_str.as_bytes()).map_err(|e| e.to_string())?;

        #[cfg(windows)]
        let symbol = unsafe {
            winapi::um::libloaderapi::GetProcAddress(self.handle, c_name.as_ptr())
        };

        #[cfg(unix)]
        let symbol = unsafe {
            libc::dlsym(self.handle, c_name.as_ptr())
        };

        if symbol.is_null() {
            return Err(format!("Failed to find symbol: {}", name_str));
        }

        Ok(unsafe { std::mem::transmute_copy(&symbol) })
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            unsafe { winapi::um::libloaderapi::FreeLibrary(self.handle); }
        }

        #[cfg(unix)]
        {
            unsafe { libc::dlclose(self.handle); }
        }
    }
}

unsafe impl Send for Library {}
unsafe impl Sync for Library {}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn test_wide_path_preserves_unpaired_surrogates() {
        use std::os::windows::ffi::OsStringExt;

        // A lone surrogate is representable in a Windows path but not in
        // UTF-8; lossy conversion would silently point at another file.
        let name = std::ffi::OsString::from_wide(&[
            'l' as u16, 'i' as u16, 'b' as u16, 0xD800, '.' as u16, 'd' as u16,
            'l' as u16, 'l' as u16,
        ]);
        let wide = wide_path(&name).expect("wide path");
        assert!(wide.contains(&0xD800));
        assert!(!wide.contains(&0xFFFD));
        assert_eq!(*wide.last().expect("NUL terminator"), 0);
    }

    #[cfg(windows)]
    #[test]
    fn test_wide_path_rejects_embedded_nul() {
        use std::os::windows::ffi::OsStringExt;

        let name = std::ffi::OsString::from_wide(&[0x41, 0, 0x42]);
        assert!(wide_path(&name).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn test_library_resolves_pointer_sized_symbols_only() {
        type GetCurrentProcessId = unsafe extern "system" fn() -> u32;

        let lib = Library::new("kernel32.dll").expect("kernel32 loads");
        let get_pid: GetCurrentProcessId =
            unsafe { lib.get_symbol("GetCurrentProcessId") }.expect("symbol");
        assert_ne!(unsafe { get_pid() }, 0);

        assert!(unsafe { lib.get_symbol::<usize>("DefinitelyNotASymbol") }.is_err());
        // An oversized T used to be copied out of a pointer-sized local (UB).
        assert!(unsafe { lib.get_symbol::<[u8; 32]>("GetCurrentProcessId") }.is_err());
    }

    #[test]
    fn test_missing_library_is_an_error() {
        assert!(Library::new("ow-platform-definitely-missing-library").is_err());
    }
}
