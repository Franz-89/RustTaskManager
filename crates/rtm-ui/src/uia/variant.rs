//! Safe helpers for COM `VARIANT` and `SAFEARRAY` values used by UI Automation.

use std::mem::ManuallyDrop;
use windows::Win32::{
    Foundation::{E_OUTOFMEMORY, VARIANT_BOOL, VARIANT_FALSE, VARIANT_TRUE},
    System::{
        Com::SAFEARRAY,
        Ole::{SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement},
        Variant::{
            VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_BSTR, VT_EMPTY, VT_I4,
            VT_UNKNOWN, VariantClear,
        },
    },
};
use windows_core::{BSTR, Error, IUnknown, Interface, Result};

/// An empty `VARIANT` (`VT_EMPTY`), telling UIA to fall back to default property handling.
pub(crate) fn variant_empty() -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_EMPTY,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 { lVal: 0 },
            }),
        },
    }
}

/// Constructs a `VT_I4` `VARIANT`.
pub(crate) fn variant_i32(value: i32) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_I4,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 { lVal: value },
            }),
        },
    }
}

/// Constructs a `VT_BOOL` `VARIANT`.
pub(crate) fn variant_bool(value: bool) -> VARIANT {
    let flag: VARIANT_BOOL = if value { VARIANT_TRUE } else { VARIANT_FALSE };
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_BOOL,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 { boolVal: flag },
            }),
        },
    }
}

/// Constructs a `VT_BSTR` `VARIANT` transferring ownership of the allocated `BSTR` to the caller/UIA.
pub(crate) fn variant_bstr(value: &str) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_BSTR,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 {
                    bstrVal: ManuallyDrop::new(BSTR::from(value)),
                },
            }),
        },
    }
}

/// Reads a `VT_BSTR` `VARIANT` as a Rust `String`, returning `None` for any other variant type.
pub(crate) fn variant_as_bstr(var: &VARIANT) -> Option<String> {
    // SAFETY: Reading the discriminant `vt` of an initialized VARIANT is valid; we only
    // access `bstrVal` after verifying `vt == VT_BSTR`.
    unsafe {
        let inner = &var.Anonymous.Anonymous;
        if inner.vt == VT_BSTR {
            Some(String::from_utf16_lossy(&inner.Anonymous.bstrVal))
        } else {
            None
        }
    }
}

/// Reads a `VT_BOOL` `VARIANT` as a `bool`, returning `None` for any other variant type.
pub(crate) fn variant_as_bool(var: &VARIANT) -> Option<bool> {
    // SAFETY: Reading `vt` of an initialized VARIANT is valid; `boolVal` is only read when
    // `vt == VT_BOOL`.
    unsafe {
        let inner = &var.Anonymous.Anonymous;
        if inner.vt == VT_BOOL {
            Some(inner.Anonymous.boolVal.as_bool())
        } else {
            None
        }
    }
}

/// RAII wrapper that frees a `VARIANT` (such as a `VT_BSTR`) with `VariantClear` on drop.
///
/// `windows::Win32::System::Variant::VARIANT` does not implement `Drop`, so temporary variants
/// borrowed by `UiaRaiseAutomationPropertyChangedEvent` must be cleared by the caller.
pub(crate) struct OwnedVariant(VARIANT);

impl OwnedVariant {
    pub(crate) fn bstr(value: &str) -> Self {
        Self(variant_bstr(value))
    }

    pub(crate) fn i32(value: i32) -> Self {
        Self(variant_i32(value))
    }

    pub(crate) fn as_raw(&self) -> &VARIANT {
        &self.0
    }
}

impl Drop for OwnedVariant {
    fn drop(&mut self) {
        // SAFETY: `self.0` was initialized by one of our variant constructors and is uniquely
        // owned by this wrapper.
        let _ = unsafe { VariantClear(&mut self.0) };
    }
}

/// Allocates a 1-dimensional `VT_I4` `SAFEARRAY` containing `values`.
pub(crate) fn make_i32_safearray(values: &[i32]) -> Result<*mut SAFEARRAY> {
    let len = u32::try_from(values.len()).map_err(|_| Error::from_hresult(E_OUTOFMEMORY))?;
    // SAFETY: `SafeArrayCreateVector` allocates a 1D COM array of `VT_I4` elements.
    let sa = unsafe { SafeArrayCreateVector(VT_I4, 0, len) };
    if sa.is_null() {
        return Err(Error::from_hresult(E_OUTOFMEMORY));
    }
    for (index, &value) in values.iter().enumerate() {
        let i = index as i32;
        // SAFETY: `sa` is a valid `VT_I4` vector of length `values.len()`, `i` is in bounds,
        // and `&value` points to an initialized `i32`.
        if let Err(err) = unsafe { SafeArrayPutElement(sa, &i, (&value as *const i32).cast()) } {
            // SAFETY: Cleaning up the partially filled `SAFEARRAY` before returning the error.
            let _ = unsafe { SafeArrayDestroy(sa) };
            return Err(err);
        }
    }
    Ok(sa)
}

/// Allocates a 1-dimensional `VT_UNKNOWN` `SAFEARRAY` containing COM interface pointers.
pub(crate) fn make_unknown_safearray(items: &[IUnknown]) -> Result<*mut SAFEARRAY> {
    let len = u32::try_from(items.len()).map_err(|_| Error::from_hresult(E_OUTOFMEMORY))?;
    // SAFETY: `SafeArrayCreateVector` allocates a 1D COM array of `VT_UNKNOWN` pointers.
    let sa = unsafe { SafeArrayCreateVector(VT_UNKNOWN, 0, len) };
    if sa.is_null() {
        return Err(Error::from_hresult(E_OUTOFMEMORY));
    }
    for (index, item) in items.iter().enumerate() {
        let i = index as i32;
        // SAFETY: For `VT_UNKNOWN`, `SafeArrayPutElement` expects the `IUnknown*` pointer directly
        // and calls `AddRef` on it. `sa` is valid and `i` is in bounds.
        if let Err(err) = unsafe { SafeArrayPutElement(sa, &i, item.as_raw()) } {
            // SAFETY: Destroys the partially populated array and releases any added refs.
            let _ = unsafe { SafeArrayDestroy(sa) };
            return Err(err);
        }
    }
    Ok(sa)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Ole::{SafeArrayGetElement, SafeArrayGetUBound};

    #[test]
    fn variant_roundtrips_bstr_and_bool() {
        let s = OwnedVariant::bstr("hello world");
        assert_eq!(variant_as_bstr(s.as_raw()).as_deref(), Some("hello world"));
        assert_eq!(variant_as_bool(s.as_raw()), None);

        let mut b = variant_bool(true);
        assert_eq!(variant_as_bool(&b), Some(true));
        assert_eq!(variant_as_bstr(&b), None);
        // SAFETY: `b` is a valid initialized `VT_BOOL` variant.
        unsafe { VariantClear(&mut b).unwrap() };

        let e = variant_empty();
        assert_eq!(variant_as_bstr(&e), None);
        assert_eq!(variant_as_bool(&e), None);
    }

    #[test]
    fn i32_safearray_preserves_elements() {
        let input = [3, 9, 42, -7];
        let sa = make_i32_safearray(&input).unwrap();
        // SAFETY: `sa` was just created with 4 `VT_I4` elements.
        unsafe {
            assert_eq!(SafeArrayGetUBound(sa, 1).unwrap(), 3);
            for (i, &expected) in input.iter().enumerate() {
                let idx = i as i32;
                let mut out = 0i32;
                SafeArrayGetElement(sa, &idx, (&mut out as *mut i32).cast()).unwrap();
                assert_eq!(out, expected);
            }
            SafeArrayDestroy(sa).unwrap();
        }
    }

    #[test]
    fn empty_unknown_safearray_succeeds() {
        let sa = make_unknown_safearray(&[]).unwrap();
        // SAFETY: `sa` is a valid empty 1D `VT_UNKNOWN` SAFEARRAY.
        unsafe {
            assert_eq!(SafeArrayGetUBound(sa, 1).unwrap(), -1);
            SafeArrayDestroy(sa).unwrap();
        }
    }
}
