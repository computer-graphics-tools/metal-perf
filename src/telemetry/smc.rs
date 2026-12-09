use std::{
    collections::HashMap,
    ffi::{c_char, c_void},
    mem::size_of,
};

use serde::Serialize;

use crate::telemetry::cf::{CfDictionaryRef, CfMutableDictionaryRef};

const KERNEL_INDEX_SMC: u32 = 2;
const SMC_CMD_READ_BYTES: u8 = 5;
const SMC_CMD_READ_KEYINFO: u8 = 9;
const SMC_RESULT_KEY_NOT_FOUND: u8 = 0x84;

unsafe extern "C" {
    static mach_task_self_: u32;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CfMutableDictionaryRef;
    fn IOServiceGetMatchingService(
        main_port: u32,
        matching: CfDictionaryRef,
    ) -> u32;
    fn IOServiceOpen(
        service: u32,
        owning_task: u32,
        connect_type: u32,
        connect: *mut u32,
    ) -> i32;
    fn IOServiceClose(connect: u32) -> i32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IOConnectCallStructMethod(
        connection: u32,
        selector: u32,
        input_struct: *const c_void,
        input_struct_cnt: usize,
        output_struct: *mut c_void,
        output_struct_cnt: *mut usize,
    ) -> i32;
}

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct SmcVers {
    pub major: u8,
    pub minor: u8,
    pub build: u8,
    pub reserved: u8,
    pub release: u16,
}

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct SmcPLimitData {
    pub version: u16,
    pub length: u16,
    pub cpu_p_limit: u32,
    pub gpu_p_limit: u32,
    pub mem_p_limit: u32,
}

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct SmcKeyInfoData {
    pub data_size: u32,
    pub data_type: u32,
    pub data_attributes: u8,
    pub _pad: [u8; 3],
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct SmcKeyData {
    pub key: u32,
    pub vers: SmcVers,
    pub _pad_vers: [u8; 2],
    pub p_limit_data: SmcPLimitData,
    pub key_info: SmcKeyInfoData,
    pub result: u8,
    pub status: u8,
    pub data8: u8,
    pub _pad_data8: u8,
    pub data32: u32,
    pub bytes: [u8; 32],
}

impl Default for SmcKeyData {
    fn default() -> Self {
        // SAFETY: `SmcKeyData` is a `#[repr(C)]` POD layout where zeroed bytes are valid.
        unsafe { std::mem::zeroed() }
    }
}

const _: () = assert!(size_of::<SmcKeyData>() == 80);

#[derive(Debug, Clone, Default, Serialize)]
pub struct SmcSnapshot {
    pub gpu_temp_c: Option<f64>,
    pub dram_temp_c: Option<f64>,
    pub cpu_temp_c: Option<f64>,
    pub ane_temp_c: Option<f64>,
    pub fan_rpm: Vec<f64>,
    pub system_power_w: Option<f64>,
    pub dc_in_power_w: Option<f64>,
    pub soc_power_w: Option<f64>,
    pub pcpu_power_w: Option<f64>,
    pub mcpu_power_w: Option<f64>,
}

/// Persistent unprivileged user-client connection to `AppleSMC`.
pub struct SmcClient {
    conn: u32,
    key_info_cache: HashMap<[u8; 4], Option<SmcKeyInfoData>>,
}

impl SmcClient {
    /// Opens an `AppleSMC` user client, returning `None` if the service is absent or blocked.
    pub fn open() -> Option<Self> {
        // SAFETY: Query and open `AppleSMC`, releasing the service object in all paths.
        unsafe {
            let matching = IOServiceMatching(c"AppleSMC".as_ptr());
            if matching.is_null() {
                return None;
            }
            let service = IOServiceGetMatchingService(0, matching.cast_const());
            if service == 0 {
                return None;
            }
            let mut conn = 0u32;
            let status = IOServiceOpen(service, mach_task_self_, 0, &raw mut conn);
            IOObjectRelease(service);
            if status != 0 || conn == 0 {
                return None;
            }
            Some(Self {
                conn,
                key_info_cache: HashMap::new(),
            })
        }
    }

    pub fn sample(&mut self) -> SmcSnapshot {
        let gpu_temp_c = self.read_temp(*b"TVDG");
        let dram_temp_c = self.read_temp(*b"TVMR").or_else(|| self.read_temp(*b"TVMX"));
        let cpu_temp_c =
            self.read_temp(*b"TVDc").or_else(|| match (self.read_temp(*b"TVDP"), self.read_temp(*b"TVDM")) {
                (Some(p), Some(m)) => Some(p.max(m)),
                (Some(p), None) => Some(p),
                (None, Some(m)) => Some(m),
                (None, None) => None,
            });
        let ane_temp_c = self.read_temp(*b"TVDA");

        let mut fan_rpm = Vec::new();
        for key in [*b"F0Ac", *b"F1Ac"] {
            if let Some(rpm) = filter_fan(self.read_key(key)) {
                fan_rpm.push(rpm);
            }
        }

        SmcSnapshot {
            gpu_temp_c,
            dram_temp_c,
            cpu_temp_c,
            ane_temp_c,
            fan_rpm,
            system_power_w: self.read_power(*b"PSTR"),
            dc_in_power_w: self.read_power(*b"PDTR"),
            soc_power_w: self.read_power(*b"PHPS").or_else(|| self.read_power(*b"PHPC")),
            pcpu_power_w: self.read_power(*b"PPSC"),
            mcpu_power_w: self.read_power(*b"PPMC"),
        }
    }

    fn read_temp(
        &mut self,
        key: [u8; 4],
    ) -> Option<f64> {
        filter_temp(self.read_key(key))
    }

    fn read_power(
        &mut self,
        key: [u8; 4],
    ) -> Option<f64> {
        filter_power(self.read_key(key))
    }

    fn read_key(
        &mut self,
        key: [u8; 4],
    ) -> Option<f64> {
        let info = self.read_key_info(key)?;
        let input = SmcKeyData {
            key: u32::from_be_bytes(key),
            key_info: SmcKeyInfoData {
                data_size: info.data_size,
                ..SmcKeyInfoData::default()
            },
            data8: SMC_CMD_READ_BYTES,
            ..SmcKeyData::default()
        };
        let output = self.call_smc(&input)?;
        decode_smc_value(info.data_type, info.data_size, &output.bytes)
    }

    fn read_key_info(
        &mut self,
        key: [u8; 4],
    ) -> Option<SmcKeyInfoData> {
        if let Some(&cached) = self.key_info_cache.get(&key) {
            return cached;
        }
        let input = SmcKeyData {
            key: u32::from_be_bytes(key),
            data8: SMC_CMD_READ_KEYINFO,
            ..SmcKeyData::default()
        };
        let info = self.call_smc(&input).and_then(|output| {
            (output.key_info.data_size > 0 && output.key_info.data_size <= 32).then_some(output.key_info)
        });
        self.key_info_cache.insert(key, info);
        info
    }

    fn call_smc(
        &self,
        input: &SmcKeyData,
    ) -> Option<SmcKeyData> {
        let mut output = SmcKeyData::default();
        let mut output_size = size_of::<SmcKeyData>();
        // SAFETY: `self.conn` is an open `AppleSMC` user client and both structs are 80-byte `SmcKeyData`.
        let status = unsafe {
            IOConnectCallStructMethod(
                self.conn,
                KERNEL_INDEX_SMC,
                (input as *const SmcKeyData).cast::<c_void>(),
                size_of::<SmcKeyData>(),
                (&raw mut output).cast::<c_void>(),
                &raw mut output_size,
            )
        };
        if status != 0 || output.result == SMC_RESULT_KEY_NOT_FOUND || output.result != 0 {
            return None;
        }
        Some(output)
    }
}

impl Drop for SmcClient {
    fn drop(&mut self) {
        if self.conn != 0 {
            // SAFETY: `self.conn` is an open user client handle created in `SmcClient::open`.
            unsafe {
                IOServiceClose(self.conn);
            }
        }
    }
}

pub fn decode_smc_value(
    data_type: u32,
    size: u32,
    bytes: &[u8; 32],
) -> Option<f64> {
    let val = match &data_type.to_be_bytes() {
        b"flt " if size >= 4 => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f64,
        b"ioft" if size >= 8 => {
            u64::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]]) as f64
                / 65536.0
        },
        b"sp78" if size >= 2 => i16::from_be_bytes([bytes[0], bytes[1]]) as f64 / 256.0,
        b"ui8 " if size >= 1 => bytes[0] as f64,
        b"ui16" if size >= 2 => u16::from_be_bytes([bytes[0], bytes[1]]) as f64,
        b"ui32" if size >= 4 => u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f64,
        _ => return None,
    };
    val.is_finite().then_some(val)
}

pub fn filter_temp(value: Option<f64>) -> Option<f64> {
    value.filter(|v| (1.0..=140.0).contains(v))
}

pub fn filter_fan(value: Option<f64>) -> Option<f64> {
    value.filter(|v| (0.0..=20000.0).contains(v))
}

pub fn filter_power(value: Option<f64>) -> Option<f64> {
    value.filter(|v| (0.0..500.0).contains(v))
}

#[cfg(test)]
mod tests {
    use std::mem::{offset_of, size_of};

    use crate::telemetry::smc::{SmcKeyData, decode_smc_value, filter_fan, filter_power, filter_temp};

    #[test]
    fn smc_key_data_layout_matches_verified_80_byte_abi() {
        assert_eq!(size_of::<SmcKeyData>(), 80);
        assert_eq!(offset_of!(SmcKeyData, key_info), 28);
        assert_eq!(offset_of!(SmcKeyData, result), 40);
        assert_eq!(offset_of!(SmcKeyData, data8), 42);
        assert_eq!(offset_of!(SmcKeyData, bytes), 48);
    }

    #[test]
    fn decodes_flt_ioft_sp78_and_unsigned_integers() {
        let mut bytes = [0u8; 32];
        bytes[0..4].copy_from_slice(&55.75f32.to_le_bytes());
        let flt_val = decode_smc_value(u32::from_be_bytes(*b"flt "), 4, &bytes).unwrap();
        assert!((flt_val - 55.75).abs() < 1e-6);

        let mut ioft_bytes = [0u8; 32];
        ioft_bytes[0..8].copy_from_slice(&(123u64 * 65536 + 32768).to_le_bytes());
        let ioft_val = decode_smc_value(u32::from_be_bytes(*b"ioft"), 8, &ioft_bytes).unwrap();
        assert!((ioft_val - 123.5).abs() < 1e-9);

        let mut ui16_bytes = [0u8; 32];
        ui16_bytes[0..2].copy_from_slice(&2450u16.to_be_bytes());
        assert_eq!(decode_smc_value(u32::from_be_bytes(*b"ui16"), 2, &ui16_bytes), Some(2450.0));

        let mut sp78_bytes = [0u8; 32];
        sp78_bytes[0..2].copy_from_slice(&(-6400i16).to_be_bytes());
        assert_eq!(decode_smc_value(u32::from_be_bytes(*b"sp78"), 2, &sp78_bytes), Some(-25.0));

        let mut ui8_bytes = [0u8; 32];
        ui8_bytes[0] = 42;
        assert_eq!(decode_smc_value(u32::from_be_bytes(*b"ui8 "), 1, &ui8_bytes), Some(42.0));

        let mut ui32_bytes = [0u8; 32];
        ui32_bytes[0..4].copy_from_slice(&123_456u32.to_be_bytes());
        assert_eq!(decode_smc_value(u32::from_be_bytes(*b"ui32"), 4, &ui32_bytes), Some(123_456.0));
    }

    #[test]
    fn rejects_non_finite_and_out_of_range_sentinels() {
        let mut nan_bytes = [0u8; 32];
        nan_bytes[0..4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert_eq!(decode_smc_value(u32::from_be_bytes(*b"flt "), 4, &nan_bytes), None);

        let mut inf_bytes = [0u8; 32];
        inf_bytes[0..4].copy_from_slice(&f32::INFINITY.to_le_bytes());
        assert_eq!(decode_smc_value(u32::from_be_bytes(*b"flt "), 4, &inf_bytes), None);

        assert_eq!(decode_smc_value(u32::from_be_bytes(*b"flt "), 2, &[0u8; 32]), None);
        assert_eq!(decode_smc_value(u32::from_be_bytes(*b"xxxx"), 4, &[0u8; 32]), None);

        assert_eq!(filter_temp(Some(0.0)), None);
        assert_eq!(filter_temp(Some(-127.0)), None);
        assert_eq!(filter_temp(Some(255.0)), None);
        assert_eq!(filter_temp(Some(55.5)), Some(55.5));

        assert_eq!(filter_fan(Some(-1.0)), None);
        assert_eq!(filter_fan(Some(25000.0)), None);
        assert_eq!(filter_fan(Some(0.0)), Some(0.0));
        assert_eq!(filter_fan(Some(2315.0)), Some(2315.0));

        assert_eq!(filter_power(Some(-0.1)), None);
        assert_eq!(filter_power(Some(500.0)), None);
        assert_eq!(filter_power(Some(0.0)), Some(0.0));
        assert_eq!(filter_power(Some(30.2)), Some(30.2));
    }
}
