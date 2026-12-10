//! A GPT disk image holding one FAT32 EFI System Partition, built without
//! root, loop devices or mtools.
//!
//! ESP contents, plus whatever the caller adds (a kernel, initrds, the
//! command-line file):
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
/// 1 MiB before the ESP (alignment, GPT) and 1 MiB after (backup GPT).
const DISK_SIZE: u64 = ESP_SIZE + 2 * MIB;
const ALIGN_LBAS: u64 = MIB / SECTOR;

/// Fixed identifiers so that tests can rely on `PARTUUID=…` from run to run.
const DISK_GUID: Uuid = uuid!("ca7c0de0-0000-4000-8000-000000000d15");
pub const ESP_PARTUUID: Uuid = uuid!("ca7c0de0-0000-4000-8000-000000000e5b");
const ESP_VOLUME_ID: u32 = 0xCA70_0E5B;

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

/// Writes a disk image named `name` next to `efi` holding `files`, and
/// returns its path.
pub fn write_disk_image(efi: &Path, name: &str, files: &[EspFile]) -> Result<PathBuf> {
    let path = efi.with_file_name(name);
    write_image(&path, files).with_context(|| format!("writing disk image {}", path.display()))?;
    eprintln!("xtask: wrote {} (GPT, {} MiB FAT32 ESP, {} files)", path.display(), ESP_SIZE / MIB, files.len());
    Ok(path)
}

fn write_image(path: &Path, files: &[EspFile]) -> Result<()> {
    let mut disk = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(path)?;
    disk.set_len(DISK_SIZE)?;

    let (first_lba, last_lba) = write_partition_table(&mut disk)?;
    let start = first_lba * SECTOR;
    let end = (last_lba + 1) * SECTOR;

    // Unbuffered on purpose: fscommon's BufStream flushes on drop and swallows errors.
    let mut esp = StdIoWrapper::new(StreamSlice::new(&mut disk, start, end)?);
    let options = FormatVolumeOptions::new()
        .fat_type(FatType::Fat32)
        .bytes_per_cluster(4096)
        .hidden_sectors(u32::try_from(first_lba)?)
        .volume_id(ESP_VOLUME_ID)
        .volume_label(*b"CATNIP ESP ");
    fatfs::format_volume(&mut esp, options).context("formatting the ESP")?;

    let fs = FileSystem::new(esp, FsOptions::new()).context("opening the new ESP")?;
    for (dest, contents) in files {
        copy_into(&fs, dest, contents).with_context(|| format!("writing /{dest}"))?;
    }
    fs.unmount()?;
    disk.flush()?;
    Ok(())
}

/// Writes the protective MBR and a GPT with one ESP; returns its LBA range.
fn write_partition_table(disk: &mut File) -> Result<(u64, u64)> {
    let lbas = DISK_SIZE / SECTOR;
    let mbr = ProtectiveMBR::with_lb_size(u32::try_from(lbas - 1).unwrap_or(u32::MAX));
    mbr.overwrite_lba0(disk).context("writing the protective MBR")?;

    let mut gpt = GptConfig::new()
        .writable(true)
        .logical_block_size(LogicalBlockSize::Lb512)
        .create_from_device(&mut *disk, Some(DISK_GUID))
        .context("creating the GPT")?;
    let id = gpt
        .add_partition("EFI System Partition", ESP_SIZE, partition_types::EFI, 0, Some(ALIGN_LBAS))
        .context("adding the ESP")?;

    let mut parts = gpt.take_partitions();
    let esp = parts.get_mut(&id).ok_or_else(|| anyhow!("ESP vanished from the partition table"))?;
    esp.part_guid = ESP_PARTUUID;
    let range = (esp.first_lba, esp.last_lba);
    gpt.update_partitions(parts).context("setting the ESP's PARTUUID")?;
    gpt.write().context("writing the GPT")?;
    disk.rewind()?;
    Ok(range)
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
