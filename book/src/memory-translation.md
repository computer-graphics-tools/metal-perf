# Understanding memory translation

Learn how the driver and firmware map GPU addresses to memory, remove those mappings, and decode a page fault.

## Overview

CPU virtual addresses, GPU virtual addresses, and physical addresses are different views of memory. The driver builds page tables that translate a GPU address to a physical one. When a kernel uses an address with no valid mapping, the GPU reports a fault.

In your app, use the GPU addresses that Metal gives you, and follow its residency and lifetime rules. Don't derive one kind of address from another.

This page describes build 26A434. Page tables, boot records, and register fields are implementation details, not an application ABI.

> **Note:** Selected CPU page-table paths use 16 KiB granules. That doesn't tell you the GPU cache-line size, the alignment of every GPU allocation, or a universal GPU page geometry.

## Decode a fault

The selected G17X MMU fault decoder accepts index 0 and uses the fields in the following table. Other indices return no decoded fault from this method.

| Field | Encoding | Reported interpretation |
| --- | --- | --- |
| Valid | Status bit 0 | Remaining fields are reported only when set |
| Reason | Status bits 1–3 | Page Invalid, AF fault, Write Only, Read Only, No Access; remaining values map to invalid |
| Requestor | Status bits 9–16 | Index into a 256-entry name table; examples include `0xa0: UMA_CORE` and `0xd0: gCDM_CS` |
| Address | Low 42 bits of the address register, shifted left by 6 | The decoded address has six zero low bits. This isn't a cache-line or page-size guarantee |
| Sideband | Status bits 23–29 | Published as `sideband` |
| Translation level | Status bits 7–8 | Published as `level` |
| Read direction | Status bit 4 | Published as the Boolean `is_read` |

### Check the reported level

The driver can compare the reported level with its page tables. The driver-managed check selects one of two table sets with address bit 42, then indexes with bits 36–41, 25–35, and 14–24. Its selected single-stage implementation tests entry bit 0 for validity. The leaf indexing corresponds to a 16 KiB granule.

![A GPU address splits into fields. Bit 42 selects a table set, bits 36 to 41 index the top table, bits 25 to 35 the middle table, and bits 14 to 24 the leaf table. The low 14 bits are the offset in a 16 KiB page.](images/address-translation.svg)

| Reported level | Condition that matches the translation check |
| --- | --- |
| 2 | The top-level entry is invalid |
| 1 | The top-level entry is valid, but the middle table is absent or its entry is invalid |
| 0 | Both ancestors are valid, but the leaf table is absent or its entry is invalid |

This check reads the translation state without repairing it. A separate configuration selects the system-managed backend, so these conditions don't cover every active translation path, and they don't guarantee recovery.

The system-managed backend submits a 16-byte query with a 64-bit address, a 32-bit level, and a zero reserved word. Its kernel handler returns a one-byte result. On the ordinary table-walk path, the result matches the missing-entry level against the reported level. An intermediate-table address outside the checked physical interval also produces a true result, without that comparison.

Query completion and the returned Boolean are separate. A nonzero handler status makes the wrapper panic, while successful completion returns the low bit of the response. The query doesn't repair mappings. The selected recovery diagnostic calls the configured check and discards its Boolean result, so this call doesn't decide whether recovery succeeds.

## Map and unmap GPU memory

There are two mapping paths:

- **System-managed.** This path requires a 16 KiB-aligned GPU address and length. It converts backing-descriptor segments into 40-byte kernel records, then submits compact batches to the protected translation interface. It collects pending unmaps and commits them separately.
- **Driver-managed.** This path also finishes pending unmaps before it adds mappings. Its selected leaf encoder combines `(address & 0x3ffffffc000)` with an unmasked flags input.

Observed buffer-descriptor paths treat existing system mappings differently from wired-page walks. You can't always treat the addresses they return as raw physical addresses.

The internal firmware-mapping helper accepts cache-selector values 0 and 1. For either value, it reuses an existing mapping attached to the resource and doesn't reapply changed access or extra-option arguments. A fresh mapping uses a GPU task reference separate from the resource's `kernel_task` reference. Request flags pass through backing-descriptor checks before the final UAT options are selected, so the requested access selector alone doesn't tell you the effective permissions.

### Table walks

The protected translation implementation walks up to three table levels with eight-byte entries. Intermediate steps require both low entry bits to be set. The leaf index uses address bits 14–24, the next level uses bits 25–35, and the root index uses a configured address mask shifted by 36. A returned leaf slot doesn't always contain a valid mapping.

### Protected mapping operations

The following table shows how each operation changes state and ownership.

| Protected mapping operation | State and ownership behavior |
| --- | --- |
| State acquisition | Validates the handle and allowed state-object type, then atomically changes the expected state to locked. Rejects an unexpected state |
| Mapping continuation | Registers applicable backing mappings and increments table usage before publishing leaf entries. Preserves segment and page progress between bounded batches |
| Unmap first pass | Clears the two low bits of each selected leaf entry and keeps its encoded address |
| Unmap synchronization | Orders entry updates, issues translation invalidation, and performs conditional permission/cache bookkeeping before the second pass |
| Unmap second pass | Unregisters applicable backing mappings and decrements leaf-table usage. Preserves progress when another continuation is required |
| Table unlink | Clears the parent entry, executes `DSB OSHST`, requests invalidation, then executes `DSB OSHNXS` before reference-count updates |

To install a table, the child table's prior reference count must be zero. To unlink one, the detached table's reference count must be one before it's decremented. Releasing the associated frame guard releases access to the metadata. It doesn't return the backing page to the physical allocator. Mapping references, table usage, metadata guards, and physical-page ownership have separate lifetimes.

### Invalidation

After a mapping changes, the driver must remove stale translations. With a valid context identifier, the direct-instruction path selects one of the following operations. You can't control this choice from your app.

| Policy or request | Instruction |
| --- | --- |
| Policy 0 | `TLBI VMALLE1OS` |
| Policy 2, or another nonzero policy with a zero address, zero length, or length at least 32 MiB | `TLBI ASIDE1OS` |
| Policy other than 0 or 2, nonzero address, positive length below 32 MiB and no larger than the system page size | `TLBI VAE1OS` |
| Same conditions, but length larger than the system page size | `TLBI RVAE1OS` |

Context identifier `0xffffffff` skips this invalidation helper. The device-specific path delegates through an optional accelerator handler. The direct barrier helper executes `DSB SY`. Translation invalidation, mapping completion, and shader completion remain separate.

The selected constructor initializes the direct-path flag and policy to zero, and startup sets both to one before entering family startup. Later configuration and per-object snapshots can still change which path is active.

## Boot memory records

Boot-time GPU setup reserves memory regions. It reads numbered memory records with a base at byte 0 and a length at byte 16. The following table shows how the configuration and firmware patch routines use them.

| Memory record | Initial length | Configuration base / length properties | Firmware patch value |
| --- | ---: | --- | --- |
| 8 | 16 KiB | `gpu-region-base` / `gpu-region-size` | `GptB`: base, when the local skip flag is clear |
| 52 | 512 KiB | `gfx-shared-region-base` / `gfx-shared-region-size` | `PTPB`: base plus per-ASC offset; `PTPS`: per-ASC length |
| 217 | 16 KiB | `gfx-shared-l2-region-base` / `gfx-shared-l2-region-size` | `Gx2S`: base |
| 56 | 16 KiB | `gfx-handoff-base` / `gfx-handoff-size` | `PplB`: base |

The initial table has 255 records of 64 bytes. All four listed base fields initially contain `0xffffffffffffffff`, which the validity check rejects, so the template gives no usable address for these regions. A valid record isn't always a populated one: the populated-record check also requires nonzero base and length.

These boot allocations are separate from the command-memory pools that grow at run time. Their metadata doesn't measure which physical pages are resident now.

### How the base addresses are assigned

The initial upper-side reservation pass visits the table in order. It handles each record with an unassigned base, a known length, and policy bit 0 clear. For these, it subtracts the stored length from the upper boundary and writes the result as the base. This pass doesn't round for alignment or rewrite the length. Earlier recorded ranges can lower its starting upper boundary. The GPU base and length properties are published on the `sgx` device-tree node.

The boot reservation allocator keeps a lower and an upper allocation boundary. A zero size request uses the record's stored length. A zero alignment request uses the allocator granule. An explicit alignment must be a power of two at least as large as that granule.

| Record policy bit 0 at byte 28 | Base assignment | Boundary update |
| --- | --- | --- |
| Clear | Round the upper boundary minus requested size down to the requested alignment | Upper boundary becomes the assigned base |
| Set | Round the lower boundary up to the requested alignment | Lower boundary becomes base plus granule-rounded length |

Both paths store a granule-rounded length and require the lower boundary to remain below the upper boundary. The selected entry rejects an already populated record and a record with policy bit 4 set. Reserving an address range doesn't prove that physical pages were acquired or that a command-memory pool has grown.

### How the firmware receives the values

For `PTPB` and `PTPS`, the callback derives a count of one or two from the argument's upper nibble and an index from its lower nibble. It divides the shared-region length by that count, and offsets the base by the index times the resulting length. The 64-bit patch helper requires a matching tag with an eight-byte payload before it copies the value.

The GFX and GFX1 boot descriptors select the same preparation callback and carry arguments `0x10` and `0x11`, which encode two partitions with indices zero and one. Early boot resolves and authenticates the callback pointers before the CPU translation transition.

The registered-descriptor preparation path builds four 48-byte callback records. The third record wraps the primary descriptor callback and supplies the current firmware context. The fourth record copies the descriptor's secondary callback. The dispatcher bounds-checks the list and skips null function pointers, and the primary wrapper validates its callback view before forwarding. A registered callback doesn't necessarily run during a particular boot.

## Firmware translation

The firmware's own CPU translation has a configurable root and shared-table inputs. The examined startup code conditionally maps a UAT table range and a separate 16 KiB shared page from supplied base and length values. These inputs are separate from host resource allocation. Values in an unmodified firmware image don't tell you the running translation roots or permissions.

### Preloaded firmware segments

Preloaded firmware segment metadata uses little-endian 32-byte records. Semicolon-separated segment names correspond to the records in order.

| Byte offset | Width | Segment field |
| --- | ---: | --- |
| 0 | 64 bits | Physical base |
| 8 | 64 bits | Firmware virtual base |
| 16 | 64 bits | Remapped base |
| 24 | 32 bits | Length in bytes |
| 28 | 32 bits | Flags |

Segment addresses apply only to the selected firmware role. The host segment object's writability flag and the firmware CPU's page-table permissions describe separate access domains.

## See also

- [Understanding faults and recovery](faults-recovery.md): what happens after a fault is reported
- [Understanding command and private memory](command-memory.md): how private-memory pools get their backing
- [Submission and scheduling](scheduler.md): residency and lifetime rules for your app
