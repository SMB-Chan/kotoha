//! TSF Display Attributes for Kotoha inline preedit underlines.
//!
//! - Input (composing): thin dotted underline (`TF_LS_DOT`)
//! - TargetConverted (focused conversion clause): thick/bold solid underline (`TF_LS_SOLID`, `fBoldLine = TRUE`)
//! - Converted (unfocused conversion clause): thin solid underline (`TF_LS_SOLID`)

use std::cell::Cell;

use windows::Win32::Foundation::{E_INVALIDARG, S_FALSE, S_OK};
use windows::Win32::UI::TextServices::{
    IEnumTfDisplayAttributeInfo, IEnumTfDisplayAttributeInfo_Impl, ITfDisplayAttributeInfo,
    ITfDisplayAttributeInfo_Impl, TF_ATTR_CONVERTED, TF_ATTR_INPUT, TF_ATTR_TARGET_CONVERTED,
    TF_CT_NONE, TF_DA_COLOR, TF_DA_COLOR_0, TF_DISPLAYATTRIBUTE, TF_LS_DOT, TF_LS_SOLID,
};
use windows_core::{BSTR, Error, GUID, Result, implement};

use crate::guids::{
    GUID_KOTOHA_ATTR_CONVERTED, GUID_KOTOHA_ATTR_INPUT, GUID_KOTOHA_ATTR_TARGET_CONVERTED,
};

#[derive(Clone, Copy)]
pub struct DisplayAttrSpec {
    pub guid: GUID,
    pub description: &'static str,
    pub attr: TF_DISPLAYATTRIBUTE,
}

fn color_none() -> TF_DA_COLOR {
    TF_DA_COLOR {
        r#type: TF_CT_NONE,
        Anonymous: TF_DA_COLOR_0 { nIndex: 0 },
    }
}

pub fn all_display_attr_specs() -> [DisplayAttrSpec; 3] {
    [
        DisplayAttrSpec {
            guid: GUID_KOTOHA_ATTR_INPUT,
            description: "Kotoha Input",
            attr: TF_DISPLAYATTRIBUTE {
                crText: color_none(),
                crBk: color_none(),
                lsStyle: TF_LS_DOT,
                fBoldLine: false.into(),
                crLine: color_none(),
                bAttr: TF_ATTR_INPUT,
            },
        },
        DisplayAttrSpec {
            guid: GUID_KOTOHA_ATTR_TARGET_CONVERTED,
            description: "Kotoha Target Converted",
            attr: TF_DISPLAYATTRIBUTE {
                crText: color_none(),
                crBk: color_none(),
                lsStyle: TF_LS_SOLID,
                fBoldLine: true.into(),
                crLine: color_none(),
                bAttr: TF_ATTR_TARGET_CONVERTED,
            },
        },
        DisplayAttrSpec {
            guid: GUID_KOTOHA_ATTR_CONVERTED,
            description: "Kotoha Converted",
            attr: TF_DISPLAYATTRIBUTE {
                crText: color_none(),
                crBk: color_none(),
                lsStyle: TF_LS_SOLID,
                fBoldLine: false.into(),
                crLine: color_none(),
                bAttr: TF_ATTR_CONVERTED,
            },
        },
    ]
}

#[implement(ITfDisplayAttributeInfo)]
pub struct KotohaDisplayAttributeInfo {
    spec: DisplayAttrSpec,
    current: Cell<TF_DISPLAYATTRIBUTE>,
}

impl KotohaDisplayAttributeInfo {
    pub fn new(spec: DisplayAttrSpec) -> ITfDisplayAttributeInfo {
        Self {
            spec,
            current: Cell::new(spec.attr),
        }
        .into()
    }
}

impl ITfDisplayAttributeInfo_Impl for KotohaDisplayAttributeInfo_Impl {
    fn GetGUID(&self) -> Result<GUID> {
        Ok(self.spec.guid)
    }

    fn GetDescription(&self) -> Result<BSTR> {
        Ok(BSTR::from(self.spec.description))
    }

    fn GetAttributeInfo(&self, pda: *mut TF_DISPLAYATTRIBUTE) -> Result<()> {
        if pda.is_null() {
            return Err(Error::from(E_INVALIDARG));
        }
        unsafe {
            *pda = self.current.get();
        }
        Ok(())
    }

    fn SetAttributeInfo(&self, pda: *const TF_DISPLAYATTRIBUTE) -> Result<()> {
        if pda.is_null() {
            return Err(Error::from(E_INVALIDARG));
        }
        unsafe {
            self.current.set(*pda);
        }
        Ok(())
    }

    fn Reset(&self) -> Result<()> {
        self.current.set(self.spec.attr);
        Ok(())
    }
}

#[implement(IEnumTfDisplayAttributeInfo)]
pub struct KotohaEnumDisplayAttributeInfo {
    index: Cell<usize>,
}

impl KotohaEnumDisplayAttributeInfo {
    pub fn new() -> IEnumTfDisplayAttributeInfo {
        Self {
            index: Cell::new(0),
        }
        .into()
    }
}

impl IEnumTfDisplayAttributeInfo_Impl for KotohaEnumDisplayAttributeInfo_Impl {
    fn Clone(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        Ok(KotohaEnumDisplayAttributeInfo {
            index: Cell::new(self.index.get()),
        }
        .into())
    }

    fn Next(
        &self,
        ulcount: u32,
        rginfo: *mut Option<ITfDisplayAttributeInfo>,
        pcfetched: *mut u32,
    ) -> Result<()> {
        let specs = all_display_attr_specs();
        let mut fetched = 0u32;
        if ulcount > 0 && rginfo.is_null() {
            return Err(Error::from(E_INVALIDARG));
        }
        while fetched < ulcount {
            let idx = self.index.get();
            if idx >= specs.len() {
                break;
            }
            unsafe {
                *rginfo.add(fetched as usize) = Some(KotohaDisplayAttributeInfo::new(specs[idx]));
            }
            self.index.set(idx + 1);
            fetched += 1;
        }
        if !pcfetched.is_null() {
            unsafe {
                *pcfetched = fetched;
            }
        }
        if fetched == ulcount {
            Ok(())
        } else {
            Err(Error::from(S_FALSE))
        }
    }

    fn Reset(&self) -> Result<()> {
        self.index.set(0);
        Ok(())
    }

    fn Skip(&self, ulcount: u32) -> Result<()> {
        let specs = all_display_attr_specs();
        let next = self.index.get().saturating_add(ulcount as usize);
        if next <= specs.len() {
            self.index.set(next);
            Ok(())
        } else {
            self.index.set(specs.len());
            Err(Error::from(S_FALSE))
        }
    }
}

pub fn get_display_attribute_info(guid: &GUID) -> Result<ITfDisplayAttributeInfo> {
    for spec in all_display_attr_specs() {
        if spec.guid == *guid {
            return Ok(KotohaDisplayAttributeInfo::new(spec));
        }
    }
    Err(Error::from(E_INVALIDARG))
}

#[allow(dead_code)]
fn _keep_s_ok() -> windows_core::HRESULT {
    S_OK
}
