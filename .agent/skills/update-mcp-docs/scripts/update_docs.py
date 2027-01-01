#!/usr/bin/env python3
"""Syncs the '## Available Tools' section in docs/mcp.md via --mcp-server-stdio."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT_DIR = Path(__file__).resolve().parents[4]
DEFAULT_DOCS_PATH = ROOT_DIR / "docs" / "mcp.md"
SECTION_HEADER = "## Available Tools"
SECTION_RE = re.compile(r"^## Available Tools\b.*?(?=^## |\Z)", re.MULTILINE | re.DOTALL)

TOOL_CATEGORIES: list[tuple[str, tuple[str, ...]]] = [
    (
        "Inspection & Reading",
        (
            "r2000_get_binary_info",
            "r2000_get_blocks",
            "r2000_read_region",
            "r2000_read_selected",
            "r2000_get_address_details",
            "r2000_get_symbols",
            "r2000_get_comments",
            "r2000_get_cross_references",
        ),
    ),
    (
        "Disassembly & Editing",
        (
            "r2000_disassemble",
            "r2000_decode_basic",
            "r2000_set_data_type",
            "r2000_set_label_name",
            "r2000_set_comment",
            "r2000_set_immediate_format",
            "r2000_set_symbolic_offset",
            "r2000_add_scope",
            "r2000_update_scope",
            "r2000_remove_scope",
            "r2000_toggle_splitter",
        ),
    ),
    (
        "Enums",
        (
            "r2000_list_enums",
            "r2000_create_project_enum",
            "r2000_update_project_enum",
            "r2000_delete_project_enum",
            "r2000_apply_enum_usage",
        ),
    ),
    (
        "Address Regions",
        (
            "r2000_list_regions",
            "r2000_set_region",
            "r2000_remove_region",
            "r2000_set_target_region",
        ),
    ),
    (
        "Navigation & Search",
        (
            "r2000_get_disassembly_cursor",
            "r2000_jump_to_address",
            "r2000_search_disassembly",
            "r2000_search_memory",
        ),
    ),
    (
        "Session, Batching & Unpacking",
        (
            "r2000_batch_execute",
            "r2000_unpack_binary",
            "r2000_save_project",
            "r2000_undo",
            "r2000_redo",
        ),
    ),
]


def fetch_tools() -> list[dict]:
    """Query tools/list from regenerator2000 in headless stdio MCP mode."""
    request = json.dumps(
        {"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}
    )
    with tempfile.TemporaryDirectory() as tmpdir:
        orig_home = Path.home()
        env = os.environ.copy()
        env.setdefault("RUSTUP_HOME", str(orig_home / ".rustup"))
        env.setdefault("CARGO_HOME", str(orig_home / ".cargo"))
        env["HOME"] = tmpdir
        env["XDG_CONFIG_HOME"] = tmpdir
        proc = subprocess.run(
            ["cargo", "run", "--quiet", "--", "--mcp-server-stdio"],
            cwd=ROOT_DIR,
            env=env,
            input=f"{request}\n",
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
    if proc.returncode != 0:
        sys.stderr.write(
            f"MCP stdio server failed (exit {proc.returncode}):\n{proc.stderr}\n"
        )
        sys.exit(1)

    for line in proc.stdout.splitlines():
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        if msg.get("id") == 1:
            tools = msg.get("result", {}).get("tools")
            if isinstance(tools, list):
                return tools
            sys.stderr.write(f"Unexpected tools/list payload: {msg}\n")
            sys.exit(1)

    sys.stderr.write("No tools/list response received from --mcp-server-stdio.\n")
    sys.exit(1)


def escape_table_cell(text: str) -> str:
    """Escape unescaped pipe characters and newlines inside a Markdown table cell."""
    collapsed = " ".join(text.splitlines())
    return re.sub(r"(?<!\\)\|", r"\\|", collapsed)


def format_markdown_table(
    headers: list[str], alignments: list[str], rows: list[list[str]]
) -> list[str]:
    """Render a column-aligned GFM Markdown table for plain-text readability."""
    all_rows = [headers, *rows]
    widths = [
        max(3, max(len(row[col]) for row in all_rows))
        for col in range(len(headers))
    ]

    def pad(cell: str, align: str, width: int) -> str:
        if align == "center":
            rem = width - len(cell)
            left = rem // 2
            return (" " * left) + cell + (" " * (rem - left))
        if align == "right":
            return cell.rjust(width)
        return cell.ljust(width)

    def sep(align: str, width: int) -> str:
        if align == "center":
            return ":" + ("-" * (width - 2)) + ":"
        if align == "right":
            return ("-" * (width - 1)) + ":"
        return ":" + ("-" * (width - 1))

    table_lines = [
        "| "
        + " | ".join(
            pad(headers[c], alignments[c], widths[c]) for c in range(len(headers))
        )
        + " |",
        "| "
        + " | ".join(sep(alignments[c], widths[c]) for c in range(len(headers)))
        + " |",
    ]
    for row in rows:
        table_lines.append(
            "| "
            + " | ".join(
                pad(row[c], alignments[c], widths[c]) for c in range(len(headers))
            )
            + " |"
        )
    return table_lines


def first_sentence(text: str) -> str:
    """Extract the concise first sentence of a tool description for summaries."""
    collapsed = " ".join(text.split())
    match = re.match(r"(.+?(?<!\be\.g)(?<!\bi\.e)\.)(?:\s|$)", collapsed)
    return match.group(1) if match else collapsed


def group_tools(tools: list[dict]) -> list[tuple[str, list[dict]]]:
    """Group tools into ordered semantic categories with an 'Other Tools' fallback."""
    by_name = {tool["name"]: tool for tool in tools}
    assigned: set[str] = set()
    grouped: list[tuple[str, list[dict]]] = []

    for category, names in TOOL_CATEGORIES:
        items = [by_name[name] for name in names if name in by_name]
        if items:
            grouped.append((category, items))
            assigned.update(name for name in names if name in by_name)

    remaining = [
        tool for name, tool in sorted(by_name.items()) if name not in assigned
    ]
    if remaining:
        grouped.append(("Other Tools", remaining))

    return grouped


def generate_markdown(tools: list[dict]) -> str:
    """Render the '## Available Tools' Markdown section with grouped collapsible drawers."""
    grouped = group_tools(tools)
    lines = [
        SECTION_HEADER,
        "",
        "Expand any tool below to inspect its full description and argument schema.",
        "",
    ]

    for category, items in grouped:
        lines.extend([f"### {category}", ""])
        summary_rows = []
        for tool in items:
            name = tool["name"]
            desc = tool.get("description", "No description provided.")
            summary = escape_table_cell(first_sentence(desc))
            summary_rows.append([f"[`{name}`](#{name})", summary])
        lines.extend(
            format_markdown_table(["Tool", "Summary"], ["left", "left"], summary_rows)
        )
        lines.append("")

        for tool in items:
            name = tool["name"]
            desc = " ".join(
                tool.get("description", "No description provided.").split()
            )
            summary = first_sentence(desc)
            lines.extend(
                [
                    f"/// details | `{name}` — {summary}",
                    "    type: abstract",
                    f"    attrs: {{id: {name}}}",
                    "",
                    desc,
                    "",
                ]
            )

            schema = tool.get("inputSchema", {})
            props = schema.get("properties", {})
            required = set(schema.get("required", []))

            if props:
                arg_rows = []
                for prop_name, prop_data in sorted(props.items()):
                    p_type = prop_data.get("type", "any")
                    if isinstance(p_type, list):
                        p_type = " \\| ".join(p_type)
                    p_desc = escape_table_cell(prop_data.get("description", "-"))
                    enum_vals = prop_data.get("enum")
                    if isinstance(enum_vals, list) and enum_vals:
                        missing_vals = [
                            str(v) for v in enum_vals if str(v) not in p_desc
                        ]
                        if missing_vals:
                            formatted = ", ".join(f"`{v}`" for v in enum_vals)
                            p_desc = f"{p_desc} Allowed values: {formatted}."
                    items_schema = prop_data.get("items")
                    if (
                        prop_data.get("type") == "array"
                        and isinstance(items_schema, dict)
                        and isinstance(items_schema.get("properties"), dict)
                    ):
                        item_req = set(items_schema.get("required", []))
                        fields = []
                        for k, v in items_schema["properties"].items():
                            k_type = v.get("type", "any")
                            req_label = "required" if k in item_req else "optional"
                            fields.append(f"`{k}` (`{k_type}`, {req_label})")
                        if fields:
                            p_desc = f"{p_desc} Each item is an object with {', '.join(fields)}."
                    is_req = "Yes" if prop_name in required else "No"
                    arg_rows.append([f"`{prop_name}`", f"`{p_type}`", is_req, p_desc])
                lines.extend(
                    format_markdown_table(
                        ["Argument", "Type", "Required", "Description"],
                        ["left", "left", "center", "left"],
                        arg_rows,
                    )
                )
            else:
                lines.append("_No arguments._")

            lines.extend(["///", ""])

    return "\n".join(lines).rstrip() + "\n"


def update_file(docs_path: Path, new_section: str) -> None:
    """Replace or append '## Available Tools' in docs_path without dropping later sections."""
    if not docs_path.is_file():
        sys.stderr.write(f"Error: {docs_path} not found.\n")
        sys.exit(1)

    content = docs_path.read_text(encoding="utf-8")
    if SECTION_RE.search(content):
        updated = SECTION_RE.sub(lambda _: new_section, content, count=1)
    else:
        updated = content.rstrip() + "\n\n" + new_section

    if not updated.endswith("\n"):
        updated += "\n"

    docs_path.write_text(updated, encoding="utf-8")
    print(f"Updated {docs_path} ({new_section.splitlines()[2]})")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--output",
        type=Path,
        default=DEFAULT_DOCS_PATH,
        help="Target Markdown file to update (defaults to docs/mcp.md).",
    )
    args = parser.parse_args()

    tools = fetch_tools()
    if not tools:
        sys.stderr.write("Error: server returned zero tools.\n")
        sys.exit(1)

    update_file(args.output.resolve(), generate_markdown(tools))


if __name__ == "__main__":
    main()
