//! A GPT disk image holding a FAT32 EFI System Partition, optionally an
//! Extended Boot Loader partition (XBOOTLDR), and an empty Linux partition
//! standing in for the root file system, so that `root=PARTUUID=…` names a
//! partition the firmware sees but cannot read. Built without root, loop
//! devices or mtools.
//!
//! ESP contents, plus whatever the caller adds (`catnip.toml`, a kernel,
//! initrds, BLS entries):
//!
//! ```text
//! /EFI/BOOT/BOOTX64.EFI       the removable-media path, so OVMF boots it with empty NVRAM
//! /EFI/catnip/catnipx64.efi   where `catnipctl install` will put it
//! ```

use std::fs::{File, OpenOptions};
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use fatfs::{FatType, FileSystem, FormatVolumeOptions, FsOptions, StdIoWrapper};
use fscommon::StreamSlice;
use gpt::GptConfig;
use gpt::disk::LogicalBlockSize;
use gpt::mbr::ProtectiveMBR;
use gpt::partition_types;
use uuid::{Uuid, uuid};

use crate::Arch;

const SECTOR: u64 = 512;
const MIB: u64 = 1024 * 1024;
/// A realistic ESP size. The image file is sparse, so it costs ~2 MiB on disk.
const ESP_SIZE: u64 = 512 * MIB;
const XBOOTLDR_SIZE: u64 = 64 * MIB;
const ROOT_SIZE: u64 = 8 * MIB;
/// 1 MiB before the partitions (alignment, GPT) and 1 MiB after (backup GPT).
const GPT_OVERHEAD: u64 = 2 * MIB;
const ALIGN_LBAS: u64 = MIB / SECTOR;

/// Fixed identifiers so that tests can rely on `PARTUUID=…` from run to run.
const DISK_GUID: Uuid = uuid!("ca7c0de0-0000-4000-8000-000000000d15");
pub const ESP_PARTUUID: Uuid = uuid!("ca7c0de0-0000-4000-8000-000000000e5b");
pub const XBOOTLDR_PARTUUID: Uuid = uuid!("ca7c0de0-0000-4000-8000-00000000b001");
pub const ROOT_PARTUUID: Uuid = uuid!("ca7c0de0-0000-4000-8000-00000000f00d");
const ESP_VOLUME_ID: u32 = 0xCA70_0E5B;
const XBOOTLDR_VOLUME_ID: u32 = 0xCA70_B001;

/// One file for the ESP: its path from the root, with `/`, and its contents.
pub type EspFile = (String, Vec<u8>);

/// Catnip at the removable-media path and at its installed path.
pub fn catnip_files(efi: &Path, arch: Arch) -> Result<Vec<EspFile>> {
    let bytes = std::fs::read(efi).with_context(|| format!("reading {}", efi.display()))?;
    Ok(vec![
        (format!("EFI/BOOT/{}", arch.removable_name()), bytes.clone()),
        (format!("EFI/catnip/{}", arch.efi_name()), bytes),
    ])
}

/// Writes a disk image named `name` next to `efi` holding `esp` on the
/// ESP and, if given, `xbootldr` on an XBOOTLDR partition after it.
/// Returns its path.
pub fn write_disk_image(efi: &Path, name: &str, esp: &[EspFile], xbootldr: Option<&[EspFile]>) -> Result<PathBuf> {
    let path = efi.with_file_name(name);
    write_image(&path, esp, xbootldr).with_context(|| format!("writing disk image {}", path.display()))?;
    let extra = xbootldr.map(|f| format!(", {} MiB XBOOTLDR with {} files", XBOOTLDR_SIZE / MIB, f.len()));
    eprintln!(
        "xtask: wrote {} (GPT, {} MiB FAT32 ESP with {} files{}, empty root partition {ROOT_PARTUUID})",
        path.display(),
        ESP_SIZE / MIB,
        esp.len(),
        extra.unwrap_or_default()
    );
    Ok(path)
}

/// A partition to create and fill.
struct Partition<'a> {
    name: &'a str,
    size: u64,
    kind: partition_types::Type,
    uuid: Uuid,
    /// `None` leaves it unformatted.
    format: Option<FormatVolumeOptions>,
    files: &'a [EspFile],
}

fn write_image(path: &Path, esp: &[EspFile], xbootldr: Option<&[EspFile]>) -> Result<()> {
    let mut partitions = vec![Partition {
        name: "EFI System Partition",
        size: ESP_SIZE,
        kind: partition_types::EFI,
        uuid: ESP_PARTUUID,
        format: Some(
            FormatVolumeOptions::new()
                .fat_type(FatType::Fat32)
                .bytes_per_cluster(4096)
                .volume_id(ESP_VOLUME_ID)
                .volume_label(*b"CATNIP ESP "),
        ),
        files: esp,
    }];
    if let Some(files) = xbootldr {
        partitions.push(Partition {
            name: "Linux extended boot",
            size: XBOOTLDR_SIZE,
            kind: partition_types::FREEDESK_BOOT,
            uuid: XBOOTLDR_PARTUUID,
            // FAT16 at this size: the firmware must read that too.
            format: Some(FormatVolumeOptions::new().volume_id(XBOOTLDR_VOLUME_ID).volume_label(*b"CATNIP XBL ")),
            files,
        });
    }
    partitions.push(Partition {
        name: "Linux root",
        size: ROOT_SIZE,
        kind: partition_types::LINUX_FS,
        uuid: ROOT_PARTUUID,
        format: None,
        files: &[],
    });
    let disk_size = partitions.iter().map(|p| p.size).sum::<u64>() + GPT_OVERHEAD;
    let mut disk = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(path)?;
    disk.set_len(disk_size)?;

    let ranges = write_partition_table(&mut disk, disk_size, &partitions)?;
    for (partition, (first_lba, last_lba)) in partitions.into_iter().zip(ranges) {
        let Some(format) = partition.format else { continue };
        let (start, end) = (first_lba * SECTOR, (last_lba + 1) * SECTOR);
        // Unbuffered on purpose: fscommon's BufStream flushes on drop and swallows errors.
        let mut volume = StdIoWrapper::new(StreamSlice::new(&mut disk, start, end)?);
        let format = format.hidden_sectors(u32::try_from(first_lba)?);
        fatfs::format_volume(&mut volume, format).with_context(|| format!("formatting the {}", partition.name))?;
        let fs =
            FileSystem::new(volume, FsOptions::new()).with_context(|| format!("opening the {}", partition.name))?;
        for (dest, contents) in partition.files {
            copy_into(&fs, dest, contents).with_context(|| format!("writing /{dest} on the {}", partition.name))?;
        }
        fs.unmount()?;
    }
    disk.flush()?;
    Ok(())
}

/// Writes the protective MBR and a GPT with `partitions`, in order; returns
/// their LBA ranges.
fn write_partition_table(disk: &mut File, disk_size: u64, partitions: &[Partition<'_>]) -> Result<Vec<(u64, u64)>> {
    let lbas = disk_size / SECTOR;
    let mbr = ProtectiveMBR::with_lb_size(u32::try_from(lbas - 1).unwrap_or(u32::MAX));
    mbr.overwrite_lba0(disk).context("writing the protective MBR")?;

    let mut gpt = GptConfig::new()
        .writable(true)
        .logical_block_size(LogicalBlockSize::Lb512)
        .create_from_device(&mut *disk, Some(DISK_GUID))
        .context("creating the GPT")?;
    let mut ids = Vec::new();
    for p in partitions {
        let id = gpt
            .add_partition(p.name, p.size, p.kind.clone(), 0, Some(ALIGN_LBAS))
            .with_context(|| format!("adding the {}", p.name))?;
        ids.push(id);
    }

    let mut parts = gpt.take_partitions();
    let mut ranges = Vec::new();
    for (id, p) in ids.iter().zip(partitions) {
        let part = parts.get_mut(id).ok_or_else(|| anyhow!("the {} vanished from the partition table", p.name))?;
        part.part_guid = p.uuid;
        ranges.push((part.first_lba, part.last_lba));
    }
    gpt.update_partitions(parts).context("setting the PARTUUIDs")?;
    gpt.write().context("writing the GPT")?;
    disk.rewind()?;
    Ok(ranges)
}

/// The names in `dir` on the ESP of the disk image at `disk`: for tests
/// that check what Catnip wrote there.
pub fn esp_dir(disk: &Path, dir: &str) -> Result<Vec<String>> {
    let gpt = GptConfig::new().writable(false).open(disk).context("reading the GPT")?;
    let esp = gpt
        .partitions()
        .values()
        .find(|p| p.part_guid == ESP_PARTUUID)
        .ok_or_else(|| anyhow!("no ESP in {}", disk.display()))?;
    let (start, end) = (esp.first_lba * SECTOR, (esp.last_lba + 1) * SECTOR);
    // fatfs may mark the volume clean on unmount: open it writable.
    let mut file = OpenOptions::new().read(true).write(true).open(disk)?;
    let volume = StdIoWrapper::new(StreamSlice::new(&mut file, start, end)?);
    let fs = FileSystem::new(volume, FsOptions::new()).context("opening the ESP")?;
    let mut names = Vec::new();
    for entry in fs.root_dir().open_dir(dir)?.iter() {
        let name = entry?.file_name();
        if name != "." && name != ".." {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

type Esp<'a> = FileSystem<StdIoWrapper<StreamSlice<&'a mut File>>>;

fn copy_into(fs: &Esp<'_>, dest: &str, contents: &[u8]) -> Result<()> {
    let root = fs.root_dir();
    let (dir, _name) = dest.rsplit_once('/').unwrap_or(("", dest));
    // fatfs creates one level at a time.
    let mut prefix = String::new();
    for part in dir.split('/').filter(|p| !p.is_empty()) {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);
        root.create_dir(&prefix)?;
    }
    let mut file = root.create_file(dest)?;
    file.truncate()?;
    file.write_all(contents)?;
    file.flush()?;
    Ok(())
}
