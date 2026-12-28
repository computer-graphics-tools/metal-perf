use crate::apple::{cf::cf_data_bytes, iokit::Service};

/// Hz values start far above this; newer chips store kHz, whose values stay far below it.
const SMALLEST_HZ: u32 = 100_000_000;
/// Clock tables per CPU cluster kind, named by the first letter of the cluster: efficiency, middle, performance.
const CPU_TABLES: [(char, &str); 5] = [
    ('E', "voltage-states1-sram"),
    ('M', "voltage-states22-sram"),
    ('M', "voltage-states23-sram"),
    ('P', "voltage-states5-sram"),
    ('P', "voltage-states13-sram"),
];

/// Clock of every performance state, in MHz, as the power manager lists them.
pub struct ClockTables {
    pub gpu: Vec<f64>,
    pub fabric: Vec<f64>,
    cpu: Vec<(char, Vec<f64>)>,
}

impl ClockTables {
    pub fn read() -> Self {
        // M6 keeps the tables in a child of the power manager.
        let managers: Vec<Service> = Service::matching(c"AppleARMIODevice")
            .unwrap_or_default()
            .into_iter()
            .filter(|service| matches!(service.name().as_deref(), Some("pmgr" | "pmgr-child")))
            .collect();
        let table = |key: &str| {
            managers
                .iter()
                .find_map(|manager| cf_data_bytes(manager.property(key)?.as_ptr()))
                .map(|bytes| decode_table(&bytes))
                .unwrap_or_default()
        };
        Self {
            gpu: table("voltage-states9"),
            fabric: table("voltage-states31"),
            cpu: CPU_TABLES.iter().map(|&(kind, key)| (kind, table(key))).collect(),
        }
    }

    /// The table for a cluster or core, if one has exactly as many entries as the channel has running states.
    pub fn cpu(
        &self,
        name: &str,
        states: usize,
    ) -> Option<&[f64]> {
        let kind = name.chars().next()?;
        self.cpu.iter().find(|(owner, table)| *owner == kind && table.len() == states).map(|(_, table)| &table[..])
    }

    #[cfg(test)]
    pub fn with_cpu(cpu: Vec<(char, Vec<f64>)>) -> Self {
        Self {
            gpu: Vec::new(),
            fabric: Vec::new(),
            cpu,
        }
    }
}

/// Pairs of little-endian `(frequency, millivolts)`.
pub fn decode_table(bytes: &[u8]) -> Vec<f64> {
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|&[a, b, c, d, ..]| {
            let frequency = u32::from_le_bytes([a, b, c, d]);
            let per_mhz = if frequency >= SMALLEST_HZ {
                1e6
            } else {
                1e3
            };
            f64::from(frequency) / per_mhz
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::apple::telemetry::clocks::{ClockTables, decode_table};

    #[test]
    fn decodes_hz_and_khz() {
        let table = |values: &[u32]| {
            decode_table(&values.iter().flat_map(|value| [value.to_le_bytes(), [0; 4]].concat()).collect::<Vec<_>>())
        };
        assert_eq!(table(&[0, 338_000_000, 1_620_000_000]), [0.0, 338.0, 1620.0]);
        assert_eq!(table(&[1_308_000, 4_608_000]), [1308.0, 4608.0]);
    }

    #[test]
    fn matches_cpu_tables_by_kind_and_length() {
        let clocks = ClockTables::with_cpu(vec![('E', vec![1.0]), ('P', vec![1.0, 2.0])]);
        assert_eq!(clocks.cpu("PCPU0", 2), Some(&[1.0, 2.0][..]));
        assert_eq!(clocks.cpu("PCPU0", 1), None);
        assert_eq!(clocks.cpu("MCPU0", 1), None);
    }
}
