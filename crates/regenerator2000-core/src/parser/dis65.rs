//! 6502bench `SourceGen` `.dis65` project file parser.

use crate::state::{Addr, AddressMap, AddressRegion, BlockType, RegionId, RegionKind};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// 6502bench `SourceGen` unsigned 32-bit sentinel (`0xFFFFFFFE`) representing `-2` (`NonAddressable`).
const DIS65_NON_ADDRESSABLE_U32: i64 = 0xFFFF_FFFE;

/// Returns `true` when a `.dis65` `Addr` field encodes a non-addressable sentinel (`-2` or `0xFFFFFFFE`).
#[must_use]
const fn is_non_addressable_addr(addr: i64) -> bool {
    addr == -2 || addr == DIS65_NON_ADDRESSABLE_U32
}

/// Deserialized 6502bench `SourceGen` `.dis65` project metadata.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Dis65Project {
    /// Schema version of the `.dis65` file.
    #[serde(rename = "_ContentVersion")]
    pub content_version: u32,
    /// Expected byte length of the companion binary file.
    #[serde(rename = "FileDataLength")]
    pub file_data_length: usize,
    /// Expected CRC-32 checksum of the companion binary file.
    #[serde(rename = "FileDataCrc32")]
    pub file_data_crc32: u32,
    /// General project properties such as CPU type.
    #[serde(rename = "ProjectProps")]
    pub project_props: ProjectProps,
    /// File-offset to CPU-address mapping entries.
    #[serde(rename = "AddressMap")]
    pub address_map: Vec<AddressMapEntry>,
    /// Code and data type hints keyed by file offset ranges.
    #[serde(rename = "TypeHints")]
    pub type_hints: Vec<TypeHintEntry>,
    /// Inline side comments keyed by decimal file offset string.
    #[serde(rename = "Comments")]
    pub comments: BTreeMap<String, String>,
    /// Multi-line block comments keyed by decimal file offset string.
    #[serde(rename = "LongComments")]
    pub long_comments: BTreeMap<String, LongCommentEntry>,
    /// User-defined symbol labels keyed by decimal file offset string.
    #[serde(rename = "UserLabels")]
    pub user_labels: BTreeMap<String, UserLabelEntry>,
}

/// Initial block types and flow-analysis seed offsets extracted from a `.dis65` project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dis65Layout {
    /// Per-byte initial block type classifications matching the loaded binary length.
    pub block_types: Vec<BlockType>,
    /// Flow-analysis entry-point byte-offset seeds derived from single-byte code hints.
    pub seeds: Vec<usize>,
}

impl Dis65Project {
    /// Converts `.dis65` type hints into initial [`BlockType`] values
    /// and flow-analysis byte-offset seed points.
    ///
    /// Single-byte `"Code"` hints (`low == high`) become flow-analysis byte-offset seeds.
    /// Multi-byte `"Code"` hints mark `block_types[low..=high]` as [`BlockType::Code`].
    #[must_use]
    pub fn to_block_types_and_seeds(&self, raw_data_len: usize) -> Dis65Layout {
        let mut block_types = vec![BlockType::DataByte; raw_data_len];
        let mut seeds = Vec::new();

        for hint in &self.type_hints {
            let start = hint.low;
            let end = hint.high;
            if start > end || end >= raw_data_len {
                continue;
            }
            if hint.hint == "Code" && start == end {
                seeds.push(start);
            } else {
                let ty = match hint.hint.as_str() {
                    "Code" => BlockType::Code,
                    _ => BlockType::DataByte,
                };
                block_types[start..=end].fill(ty);
            }
        }
        Dis65Layout { block_types, seeds }
    }

    /// Flattens the chronological `.dis65` `AddressMap` stack into a validated [`AddressMap`]
    /// of strictly disjoint [`AddressRegion`] intervals over `0..raw_data_len`.
    #[must_use]
    pub fn to_address_map(&self, raw_data_len: usize) -> AddressMap {
        #[derive(Clone, Copy)]
        enum FrameKind {
            Relocated { base_addr: Addr },
            NonAddressable,
        }

        #[derive(Clone)]
        struct Frame {
            start: usize,
            end: usize,
            kind: FrameKind,
            pre_label: Option<String>,
            disallow_inward: bool,
            disallow_outward: bool,
        }

        // Select `base_origin` from the first addressable root entry within `0..raw_data_len`
        // (skipping leading `NonAddressable` sentinels, `IsRelative` entries, and zero-length
        // entries), falling back to the first valid non-relative entry if none lies in bounds.
        let base_origin = self
            .address_map
            .iter()
            .find(|e| {
                !is_non_addressable_addr(e.addr)
                    && !e.is_relative
                    && (0..=0xFFFF).contains(&e.addr)
                    && e.length != Some(0)
                    && e.length.is_none_or(|l| l >= -1)
                    && (raw_data_len == 0 || e.offset < raw_data_len)
            })
            .or_else(|| {
                self.address_map.iter().find(|e| {
                    !is_non_addressable_addr(e.addr)
                        && !e.is_relative
                        && (0..=0xFFFF).contains(&e.addr)
                        && e.length != Some(0)
                        && e.length.is_none_or(|l| l >= -1)
                })
            })
            .map_or(Addr::ZERO, |e| {
                Addr((e.addr as u16).wrapping_sub(e.offset as u16))
            });

        if raw_data_len == 0 || self.address_map.is_empty() {
            return AddressMap::new(base_origin);
        }

        let mut active: Vec<Frame> = Vec::new();
        let mut all_frames: Vec<Frame> = Vec::new();

        for entry in &self.address_map {
            if entry.offset >= raw_data_len {
                continue;
            }
            while active.last().is_some_and(|top| top.end <= entry.offset) {
                active.pop();
            }

            let end = match entry.length {
                Some(0) => continue,
                Some(len) if len < -1 => continue,
                None | Some(-1) => active.last().map_or(raw_data_len, |p| p.end),
                Some(len) => entry.offset.saturating_add(len as usize).min(raw_data_len),
            };
            if end <= entry.offset {
                continue;
            }

            // Check NonAddressable sentinels (`-2` / `0xFFFFFFFE`) BEFORE `IsRelative`.
            let kind = if is_non_addressable_addr(entry.addr) {
                FrameKind::NonAddressable
            } else if entry.is_relative {
                let enclosing_addr = active.iter().rev().find_map(|f| match f.kind {
                    FrameKind::Relocated { base_addr } => Some(base_addr),
                    FrameKind::NonAddressable => None,
                });
                let base =
                    enclosing_addr.unwrap_or_else(|| base_origin.wrapping_add(entry.offset as u16));
                let rel = (entry.addr & 0xFFFF) as u16;
                FrameKind::Relocated {
                    base_addr: base.wrapping_add(rel),
                }
            } else {
                FrameKind::Relocated {
                    base_addr: Addr(entry.addr.clamp(0, 0xFFFF) as u16),
                }
            };

            let pre_label = entry
                .pre_label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            let frame = Frame {
                start: entry.offset,
                end,
                kind,
                pre_label,
                disallow_inward: entry.disallow_inward,
                disallow_outward: entry.disallow_outward,
            };
            active.push(frame.clone());
            all_frames.push(frame);
        }

        if all_frames.is_empty() {
            return AddressMap::new(base_origin);
        }

        let mut bp_set = BTreeSet::new();
        bp_set.insert(0);
        bp_set.insert(raw_data_len);
        for frame in &all_frames {
            bp_set.insert(frame.start);
            bp_set.insert(frame.end);
        }
        let breakpoints: Vec<usize> = bp_set.into_iter().collect();

        let mut regions: Vec<AddressRegion> = Vec::new();
        let mut next_id: u32 = 1;

        for window in breakpoints.windows(2) {
            let a = window[0];
            let b = window[1];
            if a >= b {
                continue;
            }
            // Search `all_frames` in reverse chronological order so nested/later stack entries
            // override enclosing parent frames on each `[a, b)` sub-interval.
            let Some(frame) = all_frames.iter().rev().find(|f| f.start <= a && b <= f.end) else {
                continue;
            };

            // Attach PreLabel ONLY to the initial sub-interval starting at `frame.start`.
            let seg_pre_label = if a == frame.start {
                frame.pre_label.clone()
            } else {
                None
            };

            match frame.kind {
                FrameKind::NonAddressable => {
                    regions.push(AddressRegion {
                        id: RegionId(next_id),
                        file_start: a,
                        file_end: b,
                        kind: RegionKind::NonAddressable,
                        name: None,
                        pre_label: seg_pre_label,
                        disallow_inward: frame.disallow_inward,
                        disallow_outward: frame.disallow_outward,
                    });
                    next_id += 1;
                }
                FrameKind::Relocated { base_addr } => {
                    let seg_addr_usize = usize::from(base_addr.0).saturating_add(a - frame.start);
                    if seg_addr_usize >= 0x10000 {
                        regions.push(AddressRegion {
                            id: RegionId(next_id),
                            file_start: a,
                            file_end: b,
                            kind: RegionKind::NonAddressable,
                            name: None,
                            pre_label: None,
                            disallow_inward: false,
                            disallow_outward: false,
                        });
                        next_id += 1;
                        continue;
                    }
                    let Ok(seg_addr_u16) = u16::try_from(seg_addr_usize) else {
                        continue;
                    };
                    let seg_origin = Addr(seg_addr_u16);
                    // Clamp relocated spans at `$FFFF` (`0x10000 - seg_origin`) and relegate any
                    // wrap-around overflow bytes to `NonAddressable` so `AddressMap::validate` succeeds.
                    let max_valid_len = 0x10000usize.saturating_sub(seg_addr_usize);
                    let valid_end = a + (b - a).min(max_valid_len);

                    let matches_base = usize::from(base_origin.0).checked_add(a)
                        == Some(seg_addr_usize)
                        && seg_pre_label.is_none()
                        && !frame.disallow_inward
                        && !frame.disallow_outward;
                    if !matches_base && valid_end > a {
                        regions.push(AddressRegion {
                            id: RegionId(next_id),
                            file_start: a,
                            file_end: valid_end,
                            kind: RegionKind::Relocated {
                                runtime_origin: seg_origin,
                            },
                            name: None,
                            pre_label: seg_pre_label,
                            disallow_inward: frame.disallow_inward,
                            disallow_outward: frame.disallow_outward,
                        });
                        next_id += 1;
                    }
                    if valid_end < b {
                        regions.push(AddressRegion {
                            id: RegionId(next_id),
                            file_start: valid_end,
                            file_end: b,
                            kind: RegionKind::NonAddressable,
                            name: None,
                            pre_label: None,
                            disallow_inward: frame.disallow_inward,
                            disallow_outward: frame.disallow_outward,
                        });
                        next_id += 1;
                    }
                }
            }
        }

        AddressMap::try_new(base_origin, regions, raw_data_len)
            .unwrap_or_else(|_| AddressMap::new(base_origin))
    }
}

/// CPU and target properties from the `.dis65` `ProjectProps` object.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProjectProps {
    /// Target CPU name (for example, `"6502"` or `"65C02"`).
    #[serde(rename = "CpuName")]
    pub cpu_name: String,
}

/// Mapping from a binary file byte offset to a CPU load address or region directive.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AddressMapEntry {
    /// Zero-based byte offset in the binary file.
    #[serde(rename = "Offset")]
    pub offset: usize,
    /// 16-bit CPU memory address for [`Self::offset`], or `-2` / `4294967294` (`0xFFFFFFFE`)
    /// for non-addressable regions.
    #[serde(rename = "Addr")]
    pub addr: i64,
    /// Optional byte length (`None` or `-1` floats until enclosing parent ends; `0` is ignored).
    #[serde(rename = "Length", default)]
    pub length: Option<isize>,
    /// Optional label emitted at the physical storage site immediately before the pseudo-PC block.
    #[serde(rename = "PreLabel", default)]
    pub pre_label: Option<String>,
    /// Prevents references outside this region from resolving into it.
    #[serde(rename = "DisallowInward", default)]
    pub disallow_inward: bool,
    /// Prevents references inside this region from resolving outside it.
    #[serde(rename = "DisallowOutward", default)]
    pub disallow_outward: bool,
    /// When `true`, [`Self::addr`] is added relative to the enclosing frame's base address.
    #[serde(rename = "IsRelative", default)]
    pub is_relative: bool,
}

/// Inclusive file-offset range (`low..=high`) and its `SourceGen` block hint string.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TypeHintEntry {
    /// Inclusive start byte offset in the binary file.
    #[serde(rename = "Low")]
    pub low: usize,
    /// Inclusive end byte offset in the binary file.
    #[serde(rename = "High")]
    pub high: usize,
    /// `SourceGen` type hint name (such as `"Code"` or `"Data"`).
    #[serde(rename = "Hint")]
    pub hint: String,
}

/// Multi-line comment entry from the `.dis65` `LongComments` map.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LongCommentEntry {
    /// Comment body text.
    #[serde(rename = "Text")]
    pub text: String,
}

/// Symbol label definition from the `.dis65` `UserLabels` map.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UserLabelEntry {
    /// Symbol name.
    #[serde(rename = "Label")]
    pub label: String,
    /// 16-bit target address of the symbol.
    #[serde(rename = "Value")]
    pub value: u16,
    /// Origin of the label (such as `"User"`).
    #[serde(rename = "Source")]
    pub source: String,
    /// Visibility or kind of the label (such as `"Subroutine"`, `"GlobalAddr"`, or `"NonUniqueLocalAddr"`).
    #[serde(rename = "Type")]
    pub label_type: String,
}

/// Parses a `.dis65` project file string into a [`Dis65Project`].
///
/// # Errors
///
/// Returns an error if `content` is empty, lacks the `### 6502bench SourceGen dis65` header line,
/// or contains invalid JSON after the header line.
pub fn parse_dis65(content: &str) -> anyhow::Result<Dis65Project> {
    let Some(header) = content.lines().next() else {
        return Err(anyhow::anyhow!("Empty .dis65 file"));
    };

    let trimmed_header = header.trim_start_matches('\u{FEFF}').trim();
    if !trimmed_header.starts_with("### 6502bench SourceGen dis65") {
        return Err(anyhow::anyhow!("Invalid .dis65 header: {header}"));
    }

    let (_, json_content) = content
        .split_once('\n')
        .ok_or_else(|| anyhow::anyhow!("Missing JSON body in .dis65 file"))?;
    let project: Dis65Project = serde_json::from_str(json_content)?;
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::types::BlockType;

    const SAMPLE_DIS65: &str = "\u{FEFF}### 6502bench SourceGen dis65 v1.0 ###\n\
{\n\
  \"_ContentVersion\": 5,\n\
  \"FileDataLength\": 16,\n\
  \"FileDataCrc32\": 12345678,\n\
  \"ProjectProps\": { \"CpuName\": \"6502\" },\n\
  \"AddressMap\": [{ \"Offset\": 0, \"Addr\": 4096 }],\n\
  \"TypeHints\": [\n\
    { \"Low\": 0, \"High\": 0, \"Hint\": \"Code\" },\n\
    { \"Low\": 2, \"High\": 5, \"Hint\": \"Code\" },\n\
    { \"Low\": 10, \"High\": 4, \"Hint\": \"Code\" },\n\
    { \"Low\": 0, \"High\": 99, \"Hint\": \"Code\" }\n\
  ],\n\
  \"Comments\": { \"0\": \"entry\" },\n\
  \"LongComments\": { \"2\": { \"Text\": \"header\" } },\n\
  \"UserLabels\": {\n\
    \"0\": { \"Label\": \"start\", \"Value\": 4096, \"Source\": \"User\", \"Type\": \"Subroutine\" }\n\
  }\n\
}";

    #[test]
    fn test_parse_dis65_valid_with_bom_and_inverted_hint() {
        let project = parse_dis65(SAMPLE_DIS65).expect("Valid .dis65 must parse");
        assert_eq!(project.content_version, 5);
        assert_eq!(project.file_data_length, 16);
        assert_eq!(project.project_props.cpu_name, "6502");

        // Inverted hint (Low: 10, High: 4) and out-of-bounds hint (High: 99) must be skipped without panicking.
        let layout = project.to_block_types_and_seeds(16);
        assert_eq!(layout.seeds, vec![0]);
        assert_eq!(layout.block_types[0], BlockType::DataByte);
        assert_eq!(layout.block_types[1], BlockType::DataByte);
        assert_eq!(&layout.block_types[2..=5], &[BlockType::Code; 4]);
        assert_eq!(&layout.block_types[6..], &[BlockType::DataByte; 10]);
    }

    #[test]
    fn test_parse_dis65_errors() {
        assert!(parse_dis65("").is_err());
        assert!(parse_dis65("not a dis65 header\n{}").is_err());
        assert!(parse_dis65("### 6502bench SourceGen dis65 v1.0 ###").is_err());
    }

    fn make_dis65_with_address_map(entries_json: &str, data_len: usize) -> Dis65Project {
        let content = format!(
            "### 6502bench SourceGen dis65 v1.0 ###\n\
{{\n\
  \"_ContentVersion\": 5,\n\
  \"FileDataLength\": {data_len},\n\
  \"FileDataCrc32\": 0,\n\
  \"ProjectProps\": {{ \"CpuName\": \"6502\" }},\n\
  \"AddressMap\": [{entries_json}],\n\
  \"TypeHints\": [],\n\
  \"Comments\": {{}},\n\
  \"LongComments\": {{}},\n\
  \"UserLabels\": {{}}\n\
}}"
        );
        parse_dis65(&content).expect("synthetic .dis65 must parse")
    }

    #[test]
    fn test_dis65_leading_non_addressable_base_origin_selection() {
        let project = make_dis65_with_address_map(
            r#"
            { "Offset": 0, "Addr": -2, "Length": 16 },
            { "Offset": 16, "Addr": 2049, "Length": -1 }
            "#,
            64,
        );
        let map = project.to_address_map(64);
        assert_eq!(map.base_origin, Addr(0x07F1));
        assert_eq!(map.regions().len(), 1);
        assert_eq!(map.regions()[0].file_start, 0);
        assert_eq!(map.regions()[0].file_end, 16);
        assert_eq!(map.regions()[0].kind, RegionKind::NonAddressable);
        assert_eq!(map.offset_to_addr(0), None);
        assert_eq!(map.offset_to_addr(15), None);
        assert_eq!(map.offset_to_addr(16), Some(Addr(0x0801)));
        assert_eq!(map.offset_to_addr(63), Some(Addr(0x0830)));
    }

    #[test]
    fn test_dis65_4294967294_sentinel_before_is_relative() {
        let project = make_dis65_with_address_map(
            r#"
            { "Offset": 0, "Addr": 2048, "Length": -1 },
            { "Offset": 16, "Addr": 4294967294, "Length": 8, "IsRelative": true }
            "#,
            64,
        );
        let map = project.to_address_map(64);
        assert_eq!(map.base_origin, Addr(0x0800));
        assert_eq!(map.regions().len(), 1);
        assert_eq!(map.regions()[0].file_start, 16);
        assert_eq!(map.regions()[0].file_end, 24);
        assert_eq!(map.regions()[0].kind, RegionKind::NonAddressable);
        assert_eq!(map.offset_to_addr(16), None);
        assert_eq!(map.offset_to_addr(24), Some(Addr(0x0818)));
    }

    #[test]
    fn test_dis65_stack_flattening_and_pre_label_single_attachment() {
        let project = make_dis65_with_address_map(
            r#"
            { "Offset": 0, "Addr": 2048, "Length": -1 },
            { "Offset": 256, "Addr": 768, "Length": 128, "PreLabel": "outer_src" },
            { "Offset": 288, "Addr": 1024, "Length": 32 }
            "#,
            512,
        );
        let map = project.to_address_map(512);
        assert_eq!(map.base_origin, Addr(0x0800));
        assert_eq!(map.regions().len(), 3);

        // [0x100, 0x120) @ $0300 with PreLabel "outer_src"
        assert_eq!(map.regions()[0].file_start, 0x100);
        assert_eq!(map.regions()[0].file_end, 0x120);
        assert_eq!(
            map.regions()[0].kind,
            RegionKind::Relocated {
                runtime_origin: Addr(0x0300)
            }
        );
        assert_eq!(map.regions()[0].pre_label.as_deref(), Some("outer_src"));

        // [0x120, 0x140) @ $0400 with no PreLabel
        assert_eq!(map.regions()[1].file_start, 0x120);
        assert_eq!(map.regions()[1].file_end, 0x140);
        assert_eq!(
            map.regions()[1].kind,
            RegionKind::Relocated {
                runtime_origin: Addr(0x0400)
            }
        );
        assert_eq!(map.regions()[1].pre_label, None);

        // Continuation [0x140, 0x180) @ $0340 MUST NOT duplicate "outer_src"
        assert_eq!(map.regions()[2].file_start, 0x140);
        assert_eq!(map.regions()[2].file_end, 0x180);
        assert_eq!(
            map.regions()[2].kind,
            RegionKind::Relocated {
                runtime_origin: Addr(0x0340)
            }
        );
        assert_eq!(map.regions()[2].pre_label, None);
    }

    #[test]
    fn test_dis65_floating_length_minus_one_and_zero_length() {
        let project = make_dis65_with_address_map(
            r#"
            { "Offset": 0, "Addr": 2048, "Length": -1 },
            { "Offset": 256, "Addr": 8192, "Length": 64 },
            { "Offset": 272, "Addr": 12288, "Length": -1 },
            { "Offset": 280, "Addr": 16384, "Length": 0 },
            { "Offset": 9999, "Addr": 20480, "Length": 16 }
            "#,
            512,
        );
        let map = project.to_address_map(512);
        assert_eq!(map.regions().len(), 2);
        // [0x100, 0x110) @ $2000
        assert_eq!(map.regions()[0].file_start, 0x100);
        assert_eq!(map.regions()[0].file_end, 0x110);
        assert_eq!(map.regions()[0].runtime_origin(), Some(Addr(0x2000)));
        // Floating child [0x110, 0x140) terminates at parent's end (0x100 + 64 = 0x140)
        assert_eq!(map.regions()[1].file_start, 0x110);
        assert_eq!(map.regions()[1].file_end, 0x140);
        assert_eq!(map.regions()[1].runtime_origin(), Some(Addr(0x3000)));
        // After parent ends, returns to Base Space
        assert_eq!(map.offset_to_addr(0x140), Some(Addr(0x0800 + 0x140)));
    }

    #[test]
    fn test_dis65_is_relative_nested_calculation() {
        let project = make_dis65_with_address_map(
            r#"
            { "Offset": 0, "Addr": 8192, "Length": 64 },
            { "Offset": 16, "Addr": 64, "Length": 16, "IsRelative": true }
            "#,
            64,
        );
        let map = project.to_address_map(64);
        assert_eq!(map.base_origin, Addr(0x2000));
        assert_eq!(map.regions().len(), 1);
        assert_eq!(map.regions()[0].file_start, 16);
        assert_eq!(map.regions()[0].file_end, 32);
        assert_eq!(map.regions()[0].runtime_origin(), Some(Addr(0x2040)));
    }

    #[test]
    fn test_dis65_fuzz_malformed_address_map_no_panic() {
        let project = make_dis65_with_address_map(
            r#"
            { "Offset": 0, "Addr": -99999, "Length": -1 },
            { "Offset": 4, "Addr": -1, "Length": 8 },
            { "Offset": 8, "Addr": 100000, "Length": 12 },
            { "Offset": 16, "Addr": 65520, "Length": 32 },
            { "Offset": 32, "Addr": 4096, "Length": -42 },
            { "Offset": 5000, "Addr": 8192, "Length": 10 }
            "#,
            64,
        );
        let map = project.to_address_map(64);
        assert!(
            map.validate(64).is_ok(),
            "to_address_map must always produce a validated AddressMap: {map:?}"
        );
    }

    #[test]
    fn test_dis65_relocated_overflow_past_ffff_becomes_non_addressable() {
        let project = make_dis65_with_address_map(
            r#"
            { "Offset": 0, "Addr": 2048, "Length": -1 },
            { "Offset": 16, "Addr": 65520, "Length": 32 }
            "#,
            64,
        );
        let map = project.to_address_map(64);
        assert_eq!(map.regions().len(), 2);
        assert_eq!(
            map.regions()[0].kind,
            RegionKind::Relocated {
                runtime_origin: Addr(0xFFF0),
            }
        );
        assert_eq!(map.regions()[0].file_start, 16);
        assert_eq!(map.regions()[0].file_end, 32);
        assert_eq!(
            map.regions()[1].kind,
            RegionKind::NonAddressable,
            "relocated bytes overflowing past $FFFF must degrade to NonAddressable"
        );
        assert_eq!(map.regions()[1].file_start, 32);
        assert_eq!(map.regions()[1].file_end, 48);
        assert_eq!(map.offset_to_addr(32), None);
    }
}
