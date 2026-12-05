use sysinfo::{Components, Disks, Networks, System};

pub fn info() {
    let sys = match refreshed_system() {
        Ok(sys) => sys,
        Err(error) => {
            tracing::debug!(%error, "system information unavailable");
            return;
        }
    };

    tracing::debug!(bytes = sys.total_memory(), "total memory");
    tracing::debug!(bytes = sys.used_memory(), "used memory");
    tracing::debug!(bytes = sys.total_swap(), "total swap");
    tracing::debug!(bytes = sys.used_swap(), "used swap");

    tracing::debug!(name = ?System::name(), "System name");
    tracing::debug!(kernel_version = ?System::kernel_version(), "System kernel version");
    tracing::debug!(os_version = ?System::os_version(), "System OS version");
    tracing::debug!(host_name = ?System::host_name(), "System host name");

    tracing::debug!(cpus = sys.cpus().len(), "NB CPUs");

    for (pid, process) in sys.processes() {
        tracing::trace!(
            %pid,
            name = ?process.name(),
            disk_usage = ?process.disk_usage(),
            "process"
        );
    }

    if let Ok(disks) = Disks::new_with_refreshed_list() {
        for disk in &disks {
            tracing::trace!(?disk, "disk");
        }
    }

    if let Ok(networks) = Networks::new_with_refreshed_list() {
        for (interface_name, data) in &networks {
            tracing::trace!(
                interface = ?interface_name,
                received_bytes = data.total_received(),
                transmitted_bytes = data.total_transmitted(),
                "network interface"
            );
        }
    }

    if let Ok(components) = Components::new_with_refreshed_list() {
        for component in &components {
            tracing::trace!(?component, "component");
        }
    }
}

fn refreshed_system() -> Result<System, sysinfo::Error> {
    let mut sys = System::new_all()?;
    sys.refresh_all();
    Ok(sys)
}

pub fn get_ram() -> flow_like_types::Result<u64> {
    Ok(refreshed_system()?.total_memory())
}

pub fn get_cores() -> flow_like_types::Result<u64> {
    Ok(refreshed_system()?.cpus().len() as u64)
}
