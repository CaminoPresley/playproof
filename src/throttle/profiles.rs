//! Ready-made limits. Round numbers for a kind of device, not a copy of one model.
use super::{Limits, Network, all_cores};

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Profile {
    /// 4 cores at half speed, 4 GB
    LowEndPc,
    /// 2 cores at 40% speed, 3 GB
    OldLaptop,
    /// 8 cores at 60% speed, 8 GB
    Handheld,
    /// 80 ms lag, 2% loss, 5 Mbps
    BadWifi,
    /// 120 ms lag, 1% loss, 3 Mbps
    MobileData,
    /// 250 ms lag
    FarServer,
}

impl Profile {
    pub fn limits(self) -> Limits {
        // A computer with fewer cores than the profile already is that weak.
        let device = |cores: u32, cpu, memory| Limits {
            // macOS cannot give a game fewer cores.
            cores: (!cfg!(target_os = "macos")).then(|| cores.min(all_cores())),
            cpu_percent: Some(cpu),
            memory_mb: Some(memory),
            ..Default::default()
        };
        let network = |lag_ms, loss_percent, kbps| Limits {
            network: Some(Network { lag_ms, loss_percent, kbps }),
            ..Default::default()
        };
        match self {
            Self::LowEndPc => device(4, 50, 4096),
            Self::OldLaptop => device(2, 40, 3072),
            Self::Handheld => device(8, 60, 8192),
            Self::BadWifi => network(80, 2.0, Some(5000)),
            Self::MobileData => network(120, 1.0, Some(3000)),
            Self::FarServer => network(250, 0.0, None),
        }
    }
}
