"""End-to-end HTTP/SSE verification suite for the Regenerator 2000 MCP server.

Connects to a running headless Regenerator 2000 MCP server at
``http://localhost:3000/mcp`` (normally launched in an isolated temporary
directory by ``.agent/skills/verify-mcp/scripts/verify.sh``) and exercises
tool discovery, project mutations, symbolic offsets, address regions, enums,
malformed-input validation, binary unpacking, and MCP 2026-07-28 endpoints.
"""

from collections.abc import Iterable, Mapping, Sequence, Set as AbstractSet
import dataclasses
import json
import sys
import threading
import time
from typing import Any

import requests

BASE_URL = "http://localhost:3000/mcp"


class MCPClient:
    """Minimal JSON-RPC over HTTP+SSE client for verifying the MCP server.

    Attributes:
        session_id: Negotiated ``mcp-session-id`` header assigned at init.
        msg_id: Monotonically increasing JSON-RPC request identifier counter.
        responses: Buffered JSON-RPC responses keyed by request ``id``.
        lock: Mutex protecting access to ``responses``.
        connected: Event indicating whether the background SSE stream is active.
        read_thread: Daemon thread consuming server-sent events from ``BASE_URL``.
    """

    def __init__(self) -> None:
        self.session_id: str | None = None
        self.msg_id: int = 0
        self.responses: dict[int, dict[str, Any]] = {}
        self.lock = threading.Lock()
        self.connected = threading.Event()
        self.read_thread: threading.Thread | None = None

    def start(self) -> None:
        """Initializes the MCP session and opens the background SSE stream."""
        print(f"Connecting to MCP Server at {BASE_URL}...")

        # 1. Initialize via POST (Capture Session ID)
        init_payload = {
            "jsonrpc": "2.0",
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {
                    "name": "verify_mcp",
                    "version": "1.0",
                },
            },
            "id": 1,
        }

        try:
            init_response = None
            with requests.post(
                BASE_URL,
                json=init_payload,
                headers={
                    "Accept": "application/json, text/event-stream",
                    "Content-Type": "application/json",
                },
                stream=True,
                timeout=10,
            ) as response:
                response.raise_for_status()

                self.session_id = response.headers.get("mcp-session-id")
                if not self.session_id:
                    print("Error: No mcp-session-id in response headers")
                    sys.exit(1)

                print(f"Connected. Session ID: {self.session_id}")

                for line in response.iter_lines():
                    if not line:
                        continue
                    decoded_line = line.decode("utf-8")
                    if not decoded_line.startswith("data:"):
                        continue
                    data = decoded_line[5:].strip()
                    if not data:
                        continue
                    try:
                        msg = json.loads(data)
                        if msg.get("id") == 1:
                            init_response = msg
                            break
                    except json.JSONDecodeError:
                        continue

            if not init_response or "result" not in init_response:
                print("Failed to get initialization response")
                sys.exit(1)

            print("Initialized successfully.")

            get_response = requests.get(
                BASE_URL,
                headers={
                    "Accept": "text/event-stream",
                    "mcp-session-id": self.session_id,
                },
                stream=True,
                timeout=None,
            )
            get_response.raise_for_status()

            self.read_thread = threading.Thread(
                target=self._listen_sse, args=(get_response,), daemon=True
            )
            self.read_thread.start()

            if not self.connected.wait(timeout=5):
                print("Timeout waiting for GET stream connection")
                sys.exit(1)

            self.rpc("notifications/initialized", {})

        except (requests.RequestException, UnicodeDecodeError, OSError) as err:
            print(f"Connection failed: {err}")
            sys.exit(1)

    def _listen_sse(self, initial_response: requests.Response) -> None:
        response = initial_response

        while True:
            self.connected.set()
            try:
                for line in response.iter_lines():
                    if not line:
                        continue
                    decoded_line = line.decode("utf-8")
                    if decoded_line.startswith("event:"):
                        continue
                    if decoded_line.startswith("data:"):
                        data = decoded_line[5:].strip()
                        if not data:
                            continue
                        try:
                            msg = json.loads(data)
                            self._handle_message(msg)
                        except json.JSONDecodeError:
                            print(f"Failed to decode JSON: {data}")
            except (
                requests.RequestException,
                UnicodeDecodeError,
                OSError,
            ) as err:
                print(f"SSE stream error: {err}")
            finally:
                self.connected.clear()
                if response:
                    response.close()

            print("SSE stream ended. Reconnecting...")
            time.sleep(1)

            if not self.session_id:
                print("No session ID, cannot reconnect.")
                break

            try:
                headers = {
                    "Accept": "text/event-stream",
                    "mcp-session-id": self.session_id,
                }
                print(f"Reconnecting to {BASE_URL} with session {self.session_id}")
                response = requests.get(
                    BASE_URL,
                    headers=headers,
                    stream=True,
                    timeout=None,
                )
                response.raise_for_status()
                print("Reconnected.")
                self.connected.set()
            except (requests.RequestException, OSError) as err:
                print(f"Reconnection failed: {err}")
                time.sleep(2)

    def _handle_message(self, msg: dict[str, Any]) -> None:
        if "id" in msg:
            with self.lock:
                self.responses[msg["id"]] = msg
        elif "method" in msg:
            pass

    def _wait_for_response(
        self, msg_id: int, timeout: float = 5.0
    ) -> dict[str, Any] | None:
        start_time = time.time()
        while time.time() - start_time < timeout:
            with self.lock:
                if msg_id in self.responses:
                    return self.responses.pop(msg_id)
            time.sleep(0.1)
        return None

    def rpc(
        self, method: str, params: Mapping[str, Any] | None = None
    ) -> dict[str, Any] | None:
        """Sends a JSON-RPC request or notification and waits for its response.

        Args:
            method: JSON-RPC method name (e.g., ``tools/call``).
            params: Optional mapping of JSON-RPC parameters.

        Returns:
            Decoded JSON-RPC response dictionary, or ``None`` for
            notifications or on transport/timeout failures.
        """
        if not self.connected.is_set():
            print("Waiting for connection...")
            if not self.connected.wait(timeout=10):
                print("Timeout waiting for connection")
                return None

        is_notification = method.startswith("notifications/")

        payload: dict[str, Any] = {
            "jsonrpc": "2.0",
            "method": method,
            "params": dict(params) if params is not None else {},
        }

        current_id: int | None = None
        if not is_notification:
            self.msg_id += 1
            current_id = self.msg_id
            payload["id"] = current_id

        headers = {
            "Accept": "application/json, text/event-stream",
            "Content-Type": "application/json",
            "mcp-session-id": self.session_id or "",
        }

        try:
            with requests.post(
                BASE_URL, json=payload, headers=headers, stream=True, timeout=10
            ) as response:
                if response.status_code == 200:
                    content_type = response.headers.get("Content-Type", "")
                    if "text/event-stream" in content_type:
                        for line in response.iter_lines():
                            if not line:
                                continue
                            decoded_line = line.decode("utf-8")
                            if not decoded_line.startswith("data:"):
                                continue
                            data = decoded_line[5:].strip()
                            if not data:
                                continue
                            try:
                                msg = json.loads(data)
                                if msg.get("id") == current_id:
                                    return msg
                                self._handle_message(msg)
                            except json.JSONDecodeError:
                                continue
                    else:
                        try:
                            json_resp = response.json()
                            if "result" in json_resp or "error" in json_resp:
                                return json_resp
                        except (json.JSONDecodeError, ValueError):
                            pass
                elif response.status_code != 202:
                    print(
                        f"Request failed with status {response.status_code}: "
                        f"{response.text}"
                    )
                    response.raise_for_status()

            if current_id is None:
                return None

            res = self._wait_for_response(current_id)
            if res:
                return res

            print(f"Timeout waiting for response to {method}")
            return None

        except (requests.RequestException, UnicodeDecodeError, OSError) as err:
            print(f"Request failed: {err}")
            return None


# ---------------------------------------------------------------------------
# Test helpers
# ---------------------------------------------------------------------------

EXPECTED_TOOLS: frozenset[str] = frozenset({
    "r2000_set_label_name",
    "r2000_set_comment",
    "r2000_set_data_type",
    "r2000_toggle_splitter",
    "r2000_undo",
    "r2000_redo",
    "r2000_read_region",
    "r2000_read_selected",
    "r2000_get_binary_info",
    "r2000_get_blocks",
    "r2000_get_address_details",
    "r2000_get_disassembly_cursor",
    "r2000_jump_to_address",
    "r2000_search_memory",
    "r2000_search_disassembly",
    "r2000_get_cross_references",
    "r2000_set_immediate_format",
    "r2000_get_symbols",
    "r2000_get_comments",
    "r2000_save_project",
    "r2000_batch_execute",
    "r2000_add_scope",
    "r2000_update_scope",
    "r2000_remove_scope",
    "r2000_decode_basic",
    "r2000_list_enums",
    "r2000_create_project_enum",
    "r2000_update_project_enum",
    "r2000_delete_project_enum",
    "r2000_apply_enum_usage",
    "r2000_unpack_binary",
    "r2000_disassemble",
    "r2000_set_symbolic_offset",
    "r2000_list_regions",
    "r2000_set_region",
    "r2000_remove_region",
    "r2000_set_target_region",
})

REMOVED_TOOLS: frozenset[str] = frozenset({
    "r2000_convert_region_to_code",
    "r2000_convert_region_to_bytes",
    "r2000_convert_region_to_words",
    "r2000_convert_region_to_address",
    "r2000_convert_region_to_petscii",
    "r2000_convert_region_to_screencode",
    "r2000_convert_region_to_lo_hi_address",
    "r2000_convert_region_to_hi_lo_address",
    "r2000_convert_region_to_lo_hi_word",
    "r2000_convert_region_to_hi_lo_word",
    "r2000_convert_region_to_external_file",
    "r2000_convert_region_to_undefined",
    "r2000_set_side_comment",
    "r2000_set_line_comment",
    "r2000_read_disasm_region",
    "r2000_read_hexdump_region",
    "r2000_read_selected_disasm",
    "r2000_read_selected_hexdump",
    "r2000_get_symbol_table",
    "r2000_get_all_comments",
    "r2000_get_analyzed_blocks",
})


# ---------------------------------------------------------------------------
# Tests
# ---------------------------------------------------------------------------

_DEFAULT_BASE_ADDR = 0x0800
_DEFAULT_BINARY_SIZE = 256
_OVERLAY_ORIGIN = 0x0334
_OVERLAY_SIZE = 16
_MIN_REGION_TEST_BINARY_SIZE = 40
_JSONRPC_INVALID_PARAMS = -32602

BASE_ADDR = _DEFAULT_BASE_ADDR


@dataclasses.dataclass(frozen=True)
class BinaryInfo:
    """Loaded binary origin address and size.

    Attributes:
        origin: Base load address of the loaded binary.
        size: Total byte length of the loaded binary.
    """

    origin: int
    size: int


def detect_binary_info(client: MCPClient) -> BinaryInfo:
    """Queries binary origin and size, falling back to defaults."""
    res = client.rpc(
        "tools/call",
        {"name": "r2000_get_binary_info", "arguments": {}},
    )
    if not res or "result" not in res:
        return BinaryInfo(
            origin=_DEFAULT_BASE_ADDR, size=_DEFAULT_BINARY_SIZE
        )

    content = res["result"].get("content") or []
    text = content[0].get("text", "") if content else ""
    try:
        data = json.loads(text)
    except (json.JSONDecodeError, TypeError):
        return BinaryInfo(
            origin=_DEFAULT_BASE_ADDR, size=_DEFAULT_BINARY_SIZE
        )

    if not isinstance(data, dict):
        return BinaryInfo(
            origin=_DEFAULT_BASE_ADDR, size=_DEFAULT_BINARY_SIZE
        )

    origin = data.get("origin")
    size = data.get("size", 0)
    if (
        isinstance(origin, int)
        and isinstance(size, int)
        and size >= _DEFAULT_BINARY_SIZE
    ):
        return BinaryInfo(origin=origin, size=size)
    return BinaryInfo(
        origin=_DEFAULT_BASE_ADDR, size=_DEFAULT_BINARY_SIZE
    )


def detect_base_address(client: MCPClient) -> BinaryInfo:
    """Detects binary metadata and updates the legacy base-address global."""
    global BASE_ADDR
    info = detect_binary_info(client)
    BASE_ADDR = info.origin
    return info


def test_list_tools(client: MCPClient) -> None:
    print("\nTesting tools/list...")
    res = client.rpc("tools/list")
    if not (res and "result" in res):
        print(f"FAIL: {res}")
        return

    tools = res["result"]["tools"]
    names = {t["name"] for t in tools}
    print(f"Found {len(tools)} tools: {sorted(names)}")

    missing = EXPECTED_TOOLS - names
    unexpected = REMOVED_TOOLS & names

    if missing:
        print(f"FAIL: Missing expected tools: {missing}")
    if unexpected:
        print(f"FAIL: Old/removed tools still present: {unexpected}")
    if not missing and not unexpected:
        print(f"PASS: All {len(EXPECTED_TOOLS)} expected tools present, no removed tools found.")


def test_set_label(client: MCPClient) -> None:
    print("\nTesting r2000_set_label_name...")
    res = client.rpc("tools/call", {
        "name": "r2000_set_label_name",
        "arguments": {
            "address": BASE_ADDR,
            "name": "TEST_LABEL"
        }
    })
    if res and "result" in res:
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        print(f"Tool output: {text}")
        if "Label set at" in text:
            print("PASS")
        else:
            print("FAIL: Tool response missing confirmation text")
    elif res and "error" in res:
        print(f"Error (may be OOB): {res['error']}")
    else:
        print(f"FAIL: {res}")


def test_set_comment(client: MCPClient) -> None:
    print("\nTesting r2000_set_comment (line)...")
    res = client.rpc("tools/call", {
        "name": "r2000_set_comment",
        "arguments": {
            "address": BASE_ADDR,
            "comment": "added by MCP test",
            "type": "line"
        }
    })
    if res and "result" in res:
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        print(f"Tool output: {text}")
        if "Comment set at" in text:
            print("PASS (line)")
        else:
            print("FAIL: Missing confirmation")
    else:
        print(f"FAIL: {res}")

    print("\nTesting r2000_set_comment (side)...")
    res = client.rpc("tools/call", {
        "name": "r2000_set_comment",
        "arguments": {
            "address": BASE_ADDR,
            "comment": "side comment by MCP test",
            "type": "side"
        }
    })
    if res and "result" in res:
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        if "Comment set at" in text:
            print("PASS (side)")
        else:
            print("FAIL: Missing confirmation")
    else:
        print(f"FAIL: {res}")

    print("\nTesting r2000_set_comment removal (empty string and omitted)...")
    client.rpc("tools/call", {
        "name": "r2000_set_comment",
        "arguments": {
            "address": BASE_ADDR + 1,
            "comment": "temporary side comment",
            "type": "side"
        }
    })
    res_clear = client.rpc("tools/call", {
        "name": "r2000_set_comment",
        "arguments": {
            "address": BASE_ADDR + 1,
            "comment": "",
            "type": "side"
        }
    })
    if res_clear and "result" in res_clear:
        content = res_clear["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        if "Comment removed at" in text:
            print("PASS (remove via empty string)")
        else:
            print(f"FAIL: Expected removal confirmation, got: {text}")
    else:
        print(f"FAIL: {res_clear}")


def test_set_data_type(client: MCPClient) -> None:
    print("\nTesting r2000_set_data_type...")

    cases = [
        ("code",          BASE_ADDR + 0x00, BASE_ADDR + 0x0F),
        ("byte",          BASE_ADDR + 0x10, BASE_ADDR + 0x1F),
        ("word",          BASE_ADDR + 0x20, BASE_ADDR + 0x2F),
        ("address",       BASE_ADDR + 0x30, BASE_ADDR + 0x33),
        ("petscii",       BASE_ADDR + 0x40, BASE_ADDR + 0x4F),
        ("screencode",    BASE_ADDR + 0x50, BASE_ADDR + 0x5F),
        ("lo_hi_address", BASE_ADDR + 0x60, BASE_ADDR + 0x67),
        ("hi_lo_address", BASE_ADDR + 0x68, BASE_ADDR + 0x6F),
        ("lo_hi_word",    BASE_ADDR + 0x70, BASE_ADDR + 0x77),
        ("hi_lo_word",    BASE_ADDR + 0x78, BASE_ADDR + 0x7F),
        ("external_file", BASE_ADDR + 0x80, BASE_ADDR + 0xFF),
        ("undefined",     BASE_ADDR + 0x00, BASE_ADDR + 0xFF),  # reset everything at the end
    ]

    all_pass = True
    for data_type, start, end in cases:
        res = client.rpc("tools/call", {
            "name": "r2000_set_data_type",
            "arguments": {
                "start_address": start,
                "end_address": end,
                "data_type": data_type
            }
        })
        if res and "result" in res:
            content = res["result"].get("content", [])
            text = content[0].get("text", "") if content else ""
            if "converted to" in text.lower() or "Region" in text:
                print(f"  PASS: data_type='{data_type}'")
            else:
                print(f"  FAIL: data_type='{data_type}' — unexpected response: {text}")
                all_pass = False
        elif res and "error" in res:
            print(f"  FAIL: data_type='{data_type}' — error: {res['error']['message']}")
            all_pass = False
        else:
            print(f"  FAIL: data_type='{data_type}' — no response")
            all_pass = False

    if all_pass:
        print("PASS: r2000_set_data_type — all data_type values work")

    # Test unknown data_type returns an error
    print("  Testing unknown data_type returns error...")
    res = client.rpc("tools/call", {
        "name": "r2000_set_data_type",
        "arguments": {
            "start_address": BASE_ADDR,
            "end_address": BASE_ADDR + 1,
            "data_type": "invalid_type_xyz"
        }
    })
    # r2000_set_data_type is dispatched by handle_tool_call_internal to modification_tools::set_data_type_impl,
    # which returns Err(McpError) (-32602) for unknown data_type values; handle_method wraps it as result=None, error=McpError.
    if res and "error" in res:
        print("  PASS: unknown data_type correctly returned an error")
    elif res and "result" in res:
        # The error might be embedded inside the content (some MCP servers do this)
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        if "Unknown data_type" in text or "unknown" in text.lower():
            print("  PASS: unknown data_type returned error in content")
        else:
            print(f"  FAIL: unknown data_type did not return expected error: {res}")
    else:
        print(f"  FAIL: no response for unknown data_type: {res}")


def test_read_region(client: MCPClient) -> None:
    print("\nTesting r2000_read_region (disasm)...")
    res = client.rpc("tools/call", {
        "name": "r2000_read_region",
        "arguments": {
            "start_address": BASE_ADDR,
            "end_address": BASE_ADDR + 16,
            "view": "disasm"
        }
    })
    if res and "result" in res:
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        if text:
            print(f"PASS (disasm): snippet: {text[:60]!r}...")
        else:
            print("FAIL: empty content")
    else:
        print(f"FAIL: {res}")

    print("\nTesting r2000_read_region (hexdump)...")
    res = client.rpc("tools/call", {
        "name": "r2000_read_region",
        "arguments": {
            "start_address": BASE_ADDR,
            "end_address": BASE_ADDR + 16,
            "view": "hexdump"
        }
    })
    if res and "result" in res:
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        if text:
            print(f"PASS (hexdump): snippet: {text[:60]!r}...")
        else:
            print("FAIL: empty content")
    else:
        print(f"FAIL: {res}")

    print("\nTesting r2000_read_region (default view = disasm)...")
    res = client.rpc("tools/call", {
        "name": "r2000_read_region",
        "arguments": {
            "start_address": BASE_ADDR,
            "end_address": BASE_ADDR + 1
        }
    })
    if res and "result" in res:
        print("PASS (default view)")
    else:
        print(f"FAIL: {res}")


def test_read_selected(client: MCPClient) -> None:
    print("\nTesting r2000_read_selected (disasm)...")
    res = client.rpc("tools/call", {
        "name": "r2000_read_selected",
        "arguments": {"view": "disasm"}
    })
    if res and "result" in res:
        print("PASS (disasm)")
        content = res["result"].get("content", [])
        if content:
            print(f"  Snippet: {content[0].get('text','')[:60]!r}")
    else:
        print(f"FAIL: {res}")

    print("\nTesting r2000_read_selected (hexdump)...")
    res = client.rpc("tools/call", {
        "name": "r2000_read_selected",
        "arguments": {"view": "hexdump"}
    })
    if res and "result" in res:
        print("PASS (hexdump)")
    else:
        print(f"FAIL: {res}")

    print("\nTesting r2000_read_selected (default view)...")
    res = client.rpc("tools/call", {
        "name": "r2000_read_selected",
        "arguments": {}
    })
    if res and "result" in res:
        print("PASS (default view)")
    else:
        print(f"FAIL: {res}")


def test_get_binary_info(client: MCPClient) -> None:
    print("\nTesting r2000_get_binary_info...")
    res = client.rpc("tools/call", {
        "name": "r2000_get_binary_info",
        "arguments": {}
    })
    if res and "result" in res:
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        try:
            data = json.loads(text)
            if "origin" in data and "size" in data and "system" in data:
                print(f"PASS: origin={data['origin']}, size={data['size']}, system={data['system']!r}")
            else:
                print(f"FAIL: Missing fields: {list(data.keys())}")
        except json.JSONDecodeError:
            print(f"FAIL: Could not decode JSON: {text}")
    else:
        print(f"FAIL: {res}")


def test_misc_tools(client: MCPClient) -> None:
    print("\nTesting miscellaneous tools...")

    # Search Memory
    print("- r2000_search_memory")
    res = client.rpc("tools/call", {
        "name": "r2000_search_memory",
        "arguments": {"query": "A9 00"}
    })
    print("  PASS" if res and "result" in res else f"  FAIL: {res}")

    # Get Cross References
    print("- r2000_get_cross_references")
    res = client.rpc("tools/call", {
        "name": "r2000_get_cross_references",
        "arguments": {"address": BASE_ADDR}
    })
    print("  PASS" if res and "result" in res else f"  FAIL: {res}")

    # Get Symbols
    print("- r2000_get_symbols")
    res = client.rpc("tools/call", {
        "name": "r2000_get_symbols",
        "arguments": {}
    })
    print("  PASS" if res and "result" in res else f"  FAIL: {res}")

    # Get Comments — verify structure
    print("- r2000_get_comments")
    res = client.rpc("tools/call", {
        "name": "r2000_get_comments",
        "arguments": {}
    })
    if res and "result" in res:
        try:
            content_text = res["result"]["content"][0]["text"]
            comments = json.loads(content_text)
            if isinstance(comments, list):
                print(f"  PASS: list of {len(comments)} comment(s)")
                if comments:
                    c = comments[0]
                    if "address" in c and "type" in c and "comment" in c:
                        print(f"  PASS: structure OK — {c}")
                    else:
                        print(f"  FAIL: bad structure: {c}")
            else:
                print("  FAIL: not a list")
        except (json.JSONDecodeError, KeyError, IndexError, TypeError) as err:
            print(f"  FAIL: {err}")
    else:
        print(f"  FAIL: {res}")

    # Set Immediate Format
    print("- r2000_set_immediate_format")
    res = client.rpc("tools/call", {
        "name": "r2000_set_immediate_format",
        "arguments": {"address": BASE_ADDR, "format": "binary"}
    })
    print("  PASS" if res and "result" in res else f"  FAIL: {res}")

    # Save Project
    print("- r2000_save_project")
    res = client.rpc("tools/call", {
        "name": "r2000_save_project",
        "arguments": {}
    })
    if res and "error" in res:
        print(f"  PASS: expected error — {res['error']['message']}")
    elif res and "result" in res:
        print("  PASS: saved project")
    else:
        print(f"  FAIL: {res}")


def test_search_disassembly(client: MCPClient) -> None:
    print("\nTesting r2000_search_disassembly...")

    def call(arguments: Mapping[str, Any]) -> dict[str, Any] | None:
        return client.rpc("tools/call", {
            "name": "r2000_search_disassembly",
            "arguments": arguments,
        })

    def get_results(res: Mapping[str, Any]) -> list[dict[str, Any]] | None:
        """Parse the JSON result list from an MCP response."""
        try:
            text = res["result"]["content"][0]["text"]
            return json.loads(text)
        except (json.JSONDecodeError, KeyError, IndexError, TypeError):
            return None

    # Plain-text search — should return a list (possibly empty on a blank project)
    print("- plain-text search (query='NOP')")
    res = call({"query": "NOP"})
    if res and "result" in res:
        results = get_results(res)
        if isinstance(results, list):
            print(f"  PASS: returned {len(results)} result(s)")
            if results:
                r = results[0]
                required_keys = {"address", "address_decimal", "label", "mnemonic", "operand", "comment"}
                if required_keys.issubset(r.keys()):
                    print(f"  PASS: result structure OK — {r['address']} {r['mnemonic']} {r['operand']}")
                else:
                    print(f"  FAIL: missing keys in result: {set(r.keys())}")
        else:
            print(f"  FAIL: expected list, got: {results}")
    else:
        print(f"  FAIL: {res}")

    # Regex search — valid pattern
    print("- regex search (query='NOP|BRK', use_regex=True)")
    res = call({"query": "NOP|BRK", "use_regex": True})
    if res and "result" in res:
        results = get_results(res)
        if isinstance(results, list):
            print(f"  PASS: regex search returned {len(results)} result(s)")
        else:
            print(f"  FAIL: expected list, got: {results}")
    else:
        print(f"  FAIL: {res}")

    # Regex search — invalid pattern must return an error
    print("- regex search with invalid pattern (expect error)")
    res = call({"query": "[unclosed", "use_regex": True})
    if res and "error" in res:
        print(f"  PASS: invalid regex correctly returned error — {res['error']['message'][:60]!r}")
    elif res and "result" in res:
        # Some servers surface errors inside content
        text = res["result"].get("content", [{}])[0].get("text", "")
        if "invalid regex" in text.lower() or "regex" in text.lower():
            print(f"  PASS (error in content): {text[:60]!r}")
        else:
            print(f"  FAIL: expected error for invalid regex, got: {text[:60]!r}")
    else:
        print(f"  FAIL: no response")

    # Filter flags — search only labels
    print("- filter: search_labels=True, search_comments=False, search_instructions=False")
    res = call({"query": "NOP", "search_labels": True, "search_comments": False, "search_instructions": False})
    if res and "result" in res:
        print("  PASS: filter flags accepted")
    else:
        print(f"  FAIL: {res}")

    # max_results cap
    print("- max_results=1")
    res = call({"query": "NOP", "max_results": 1})
    if res and "result" in res:
        results = get_results(res)
        if isinstance(results, list) and len(results) <= 1:
            print(f"  PASS: max_results respected ({len(results)} result(s))")
        else:
            print(f"  FAIL: got {len(results) if isinstance(results, list) else '?'} results with max_results=1")
    else:
        print(f"  FAIL: {res}")


def test_list_resources(client: MCPClient) -> None:
    print("\nTesting resources/list...")
    res = client.rpc("resources/list")
    if res and "result" in res:
        resources = res["result"]["resources"]
        uris = [r["uri"] for r in resources]
        print(f"Found {len(resources)} resources: {uris}")
        if "disassembly://current" in uris and "binary://main" in uris:
            print("PASS")
        else:
            print("FAIL: Missing expected resources")
    else:
        print(f"FAIL: {res}")


def test_get_disassembly_cursor(client: MCPClient) -> None:
    print("\nTesting r2000_get_disassembly_cursor...")
    res = client.rpc("tools/call", {
        "name": "r2000_get_disassembly_cursor",
        "arguments": {}
    })
    if res and "result" in res:
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        print(f"PASS: cursor at {text}")
    elif res and "error" in res:
        print(f"PASS (valid error — empty project): {res['error']['message']}")
    else:
        print(f"FAIL: {res}")


def test_jump_to_address(client: MCPClient) -> None:
    print("\nTesting r2000_jump_to_address...")

    print("- Getting current cursor...")
    res1 = client.rpc("tools/call", {
        "name": "r2000_get_disassembly_cursor",
        "arguments": {}
    })
    if res1 and "result" in res1:
        text = res1["result"].get("content", [{}])[0].get("text", "?")
        print(f"  Current: {text}")

    expected_hex = f"${BASE_ADDR:04X}"
    print(f"- Jumping to {expected_hex} ({BASE_ADDR})...")
    res2 = client.rpc("tools/call", {
        "name": "r2000_jump_to_address",
        "arguments": {"address": BASE_ADDR}
    })
    if res2 and "result" in res2:
        res3 = client.rpc("tools/call", {
            "name": "r2000_get_disassembly_cursor",
            "arguments": {}
        })
        if res3 and "result" in res3:
            addr_text = res3["result"].get("content", [{}])[0].get("text", "")
            print(f"  New cursor: {addr_text}")
            print("PASS" if expected_hex in addr_text else f"FAIL: Cursor did not move to {expected_hex}")
        else:
            print("FAIL: Could not verify cursor after jump")
    elif res2 and "error" in res2:
        print(f"FAIL (jump error): {res2['error']['message']}")
    else:
        print(f"FAIL: {res2}")


def test_batch_execute(client: MCPClient) -> None:
    print("\nTesting r2000_batch_execute...")

    calls = [
        {
            "name": "r2000_set_label_name",
            "arguments": {"address": BASE_ADDR + 5, "name": "BATCH_LABEL"}
        },
        {
            "name": "r2000_set_comment",
            "arguments": {"address": BASE_ADDR + 5, "comment": "Batch Comment", "type": "side"}
        },
        {
            "name": "r2000_set_data_type",
            "arguments": {"start_address": BASE_ADDR, "end_address": BASE_ADDR + 0x0F, "data_type": "code"}
        },
    ]

    res = client.rpc("tools/call", {
        "name": "r2000_batch_execute",
        "arguments": {"calls": calls}
    })

    if res and "result" in res and "content" in res["result"]:
        content_text = res["result"]["content"][0]["text"]
        try:
            results = json.loads(content_text)
            if isinstance(results, list) and len(results) == len(calls):
                failed = [r for r in results if r.get("status") != "success"]
                if not failed:
                    print(f"PASS: All {len(calls)} batch calls succeeded")
                else:
                    print(f"FAIL: {len(failed)} call(s) failed: {failed}")
            else:
                print(f"FAIL: Expected {len(calls)} results, got: {results}")
        except (json.JSONDecodeError, TypeError) as err:
            print(f"FAIL: JSON parsing error: {err}")
    elif res and "error" in res:
        print(f"FAIL: {res['error']}")
    else:
        print(f"FAIL: No response: {res}")


def test_toggle_splitter(client: MCPClient) -> None:
    print("\nTesting r2000_toggle_splitter...")
    res = client.rpc("tools/call", {
        "name": "r2000_toggle_splitter",
        "arguments": {"address": BASE_ADDR + 0x10}
    })
    if res and "result" in res:
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        if "Splitter toggled" in text:
            print(f"PASS: {text}")
        else:
            print(f"FAIL: unexpected response: {text}")
    elif res and "error" in res:
        print(f"FAIL: {res['error']['message']}")
    else:
        print(f"FAIL: {res}")


def test_add_scope(client: MCPClient) -> None:
    print("\nTesting r2000_add_scope / r2000_update_scope / r2000_remove_scope...")
    res = client.rpc("tools/call", {
        "name": "r2000_add_scope",
        "arguments": {"start_address": BASE_ADDR, "end_address": BASE_ADDR + 0x10}
    })
    if res and "result" in res:
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        if "Added Scope" in text:
            print(f"PASS: {text}")
        else:
            print(f"FAIL: unexpected response: {text}")
    elif res and "error" in res:
        print(f"FAIL: {res['error']['message']}")
    else:
        print(f"FAIL: {res}")
        return

    upd = client.rpc("tools/call", {
        "name": "r2000_update_scope",
        "arguments": {
            "address": BASE_ADDR + 2,
            "end_address": BASE_ADDR + 0x14,
            "label": "mcp_scope_test",
            "variables": {"$FB": "src_ptr", "$FD": "dst_ptr"},
        }
    })
    if upd and "result" in upd:
        text = upd["result"].get("content", [{}])[0].get("text", "")
        if "Updated scope" in text:
            print(f"PASS (update_scope): {text}")
        else:
            print(f"FAIL (update_scope): unexpected response: {text}")
    else:
        print(f"FAIL (update_scope): {upd}")

    rm = client.rpc("tools/call", {
        "name": "r2000_remove_scope",
        "arguments": {"address": BASE_ADDR + 2}
    })
    if rm and "result" in rm:
        text = rm["result"].get("content", [{}])[0].get("text", "")
        if "Removed scope" in text:
            print(f"PASS (remove_scope): {text}")
        else:
            print(f"FAIL (remove_scope): unexpected response: {text}")
    else:
        print(f"FAIL (remove_scope): {rm}")

    # Re-add scope so subsequent undo/redo tests still have a scope command on top.
    client.rpc("tools/call", {
        "name": "r2000_add_scope",
        "arguments": {"start_address": BASE_ADDR, "end_address": BASE_ADDR + 0x10}
    })


def test_undo_redo(client: MCPClient) -> None:
    print("\nTesting r2000_undo / r2000_redo...")
    res = client.rpc("tools/call", {"name": "r2000_undo", "arguments": {}})
    if res and "result" in res:
        print(f"PASS (undo): {res['result'].get('content', [{}])[0].get('text','')}")
    else:
        print(f"FAIL (undo): {res}")

    res = client.rpc("tools/call", {"name": "r2000_redo", "arguments": {}})
    if res and "result" in res:
        print(f"PASS (redo): {res['result'].get('content', [{}])[0].get('text','')}")
    else:
        print(f"FAIL (redo): {res}")


def assert_error(res: Mapping[str, Any] | None, description: str) -> bool:
    """Assert that an MCP response contains an error (not a result). Prints PASS/FAIL."""
    if res and "error" in res:
        msg = res["error"].get("message", "")
        print(f"  PASS: {description!r} -> error: {msg!r}")
        return True
    elif res and "result" in res:
        # Some servers wrap errors inside content; check for that too.
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        if "error" in text.lower() or "missing" in text.lower() or "invalid" in text.lower():
            print(f"  PASS (error in content): {description!r} -> {text[:80]!r}")
            return True
        print(f"  FAIL: {description!r} — expected error, got result: {text[:80]!r}")
        return False
    else:
        print(f"  FAIL: {description!r} — no response")
        return False


def test_malformed_calls(client: MCPClient) -> None:
    print("\nTesting malformed MCP calls (all should return errors)...")
    all_pass = True

    def check(res: Mapping[str, Any] | None, description: str) -> None:
        nonlocal all_pass
        if not assert_error(res, description):
            all_pass = False

    def call(name: str, arguments: Mapping[str, Any]) -> dict[str, Any] | None:
        return client.rpc("tools/call", {"name": name, "arguments": arguments})

    # -----------------------------------------------------------------------
    # Unknown tool
    # -----------------------------------------------------------------------
    check(
        call("r2000_nonexistent_tool", {}),
        "unknown tool name"
    )

    # -----------------------------------------------------------------------
    # r2000_set_comment — the original silent-failure bug
    # -----------------------------------------------------------------------
    # Wrong key for 'comment' (used to be 'text' in agent calls)
    check(
        call("r2000_set_comment", {"address": 0x1000, "text": "hello", "type": "line"}),
        "r2000_set_comment: 'text' instead of 'comment'"
    )
    # Wrong key for 'type' (used to be 'comment_type' in agent calls)
    check(
        call("r2000_set_comment", {"address": 0x1000, "comment": "hello", "comment_type": "line"}),
        "r2000_set_comment: 'comment_type' instead of 'type'"
    )
    # Non-string 'comment' type
    check(
        call("r2000_set_comment", {"address": 0x1000, "comment": 123, "type": "line"}),
        "r2000_set_comment: non-string 'comment'"
    )
    # Missing 'type' entirely
    check(
        call("r2000_set_comment", {"address": 0x1000, "comment": "hello"}),
        "r2000_set_comment: missing 'type'"
    )
    # Invalid 'type' enum value
    check(
        call("r2000_set_comment", {"address": 0x1000, "comment": "hello", "type": "inline"}),
        "r2000_set_comment: invalid 'type' value 'inline'"
    )
    # Missing 'address'
    check(
        call("r2000_set_comment", {"comment": "hello", "type": "line"}),
        "r2000_set_comment: missing 'address'"
    )

    # -----------------------------------------------------------------------
    # r2000_set_label_name
    # -----------------------------------------------------------------------
    check(
        call("r2000_set_label_name", {"name": "LABEL_NO_ADDR"}),
        "r2000_set_label_name: missing 'address'"
    )
    check(
        call("r2000_set_label_name", {"address": 0x1000}),
        "r2000_set_label_name: missing 'name'"
    )

    # -----------------------------------------------------------------------
    # r2000_set_data_type
    # -----------------------------------------------------------------------
    check(
        call("r2000_set_data_type", {"start_address": 0x1000, "end_address": 0x100F}),
        "r2000_set_data_type: missing 'data_type'"
    )
    check(
        call("r2000_set_data_type", {"start_address": 0x1000, "end_address": 0x100F, "data_type": "banana"}),
        "r2000_set_data_type: invalid 'data_type' value 'banana'"
    )
    check(
        call("r2000_set_data_type", {"end_address": 0x100F, "data_type": "code"}),
        "r2000_set_data_type: missing 'start_address'"
    )
    check(
        call("r2000_set_data_type", {"start_address": 0x100F, "end_address": 0x1000, "data_type": "code"}),
        "r2000_set_data_type: start > end"
    )

    # -----------------------------------------------------------------------
    # r2000_read_region
    # -----------------------------------------------------------------------
    check(
        call("r2000_read_region", {"end_address": 0x100F}),
        "r2000_read_region: missing 'start_address'"
    )
    check(
        call("r2000_read_region", {"start_address": 0x1000}),
        "r2000_read_region: missing 'end_address'"
    )
    check(
        call("r2000_read_region", {"start_address": 0x1000, "end_address": 0x100F, "view": "text"}),
        "r2000_read_region: invalid 'view' value 'text'"
    )

    # -----------------------------------------------------------------------
    # r2000_read_selected
    # -----------------------------------------------------------------------
    check(
        call("r2000_read_selected", {"view": "raw"}),
        "r2000_read_selected: invalid 'view' value 'raw'"
    )

    # -----------------------------------------------------------------------
    # r2000_set_immediate_format
    # -----------------------------------------------------------------------
    check(
        call("r2000_set_immediate_format", {"address": 0x1000}),
        "r2000_set_immediate_format: missing 'format'"
    )
    check(
        call("r2000_set_immediate_format", {"address": 0x1000, "format": "octal"}),
        "r2000_set_immediate_format: invalid 'format' value 'octal'"
    )
    check(
        call("r2000_set_immediate_format", {"format": "hex"}),
        "r2000_set_immediate_format: missing 'address'"
    )
    check(
        call("r2000_set_immediate_format", {"address": 0x1000, "format": "low_byte"}),
        "r2000_set_immediate_format: missing 'target_address'"
    )

    # -----------------------------------------------------------------------
    # r2000_get_symbols
    # -----------------------------------------------------------------------
    check(
        call("r2000_get_symbols", {"kind": "admin"}),
        "r2000_get_symbols: invalid 'kind' value 'admin'"
    )
    check(
        call("r2000_get_symbols", {"start_address": 0x1000}),
        "r2000_get_symbols: start_address without end_address"
    )
    check(
        call("r2000_get_symbols", {"end_address": 0x100F}),
        "r2000_get_symbols: end_address without start_address"
    )
    check(
        call("r2000_get_symbols", {"start_address": 0x100F, "end_address": 0x1000}),
        "r2000_get_symbols: start > end"
    )

    # -----------------------------------------------------------------------
    # r2000_get_comments
    # -----------------------------------------------------------------------
    check(
        call("r2000_get_comments", {"type": "block"}),
        "r2000_get_comments: invalid 'type' value 'block'"
    )
    check(
        call("r2000_get_comments", {"start_address": 0x1000}),
        "r2000_get_comments: start_address without end_address"
    )
    check(
        call("r2000_get_comments", {"end_address": 0x100F}),
        "r2000_get_comments: end_address without start_address"
    )
    check(
        call("r2000_get_comments", {"start_address": 0x100F, "end_address": 0x1000}),
        "r2000_get_comments: start > end"
    )

    # -----------------------------------------------------------------------
    # r2000_get_address_details / r2000_get_cross_references / r2000_jump_to_address
    # -----------------------------------------------------------------------
    check(
        call("r2000_get_address_details", {}),
        "r2000_get_address_details: missing 'address'"
    )
    check(
        call("r2000_get_cross_references", {}),
        "r2000_get_cross_references: missing 'address'"
    )
    check(
        call("r2000_jump_to_address", {}),
        "r2000_jump_to_address: missing 'address'"
    )

    # -----------------------------------------------------------------------
    # r2000_toggle_splitter / r2000_add_scope
    # -----------------------------------------------------------------------
    check(
        call("r2000_toggle_splitter", {}),
        "r2000_toggle_splitter: missing 'address'"
    )
    check(
        call("r2000_add_scope", {"start_address": 0x1000}),
        "r2000_add_scope: missing 'end_address'"
    )
    check(
        call("r2000_add_scope", {"end_address": 0x1010}),
        "r2000_add_scope: missing 'start_address'"
    )
    check(
        call("r2000_add_scope", {"start_address": 0x1010, "end_address": 0x1000}),
        "r2000_add_scope: start > end"
    )

    # -----------------------------------------------------------------------
    # r2000_search_memory
    # -----------------------------------------------------------------------
    check(
        call("r2000_search_memory", {}),
        "r2000_search_memory: missing 'query'"
    )

    # -----------------------------------------------------------------------
    # r2000_search_disassembly
    # -----------------------------------------------------------------------
    check(
        call("r2000_search_disassembly", {}),
        "r2000_search_disassembly: missing 'query'"
    )

    # -----------------------------------------------------------------------
    # r2000_batch_execute
    # -----------------------------------------------------------------------
    check(
        call("r2000_batch_execute", {}),
        "r2000_batch_execute: missing 'calls'"
    )

    # -----------------------------------------------------------------------
    # Enums validation checks
    # -----------------------------------------------------------------------
    # Create: missing 'variants'
    check(
        call("r2000_create_project_enum", {"name": "invalid_mcp_enum"}),
        "r2000_create_project_enum: missing 'variants'"
    )
    # Create: invalid name format (spaces)
    check(
        call("r2000_create_project_enum", {"name": "invalid name here", "variants": {}}),
        "r2000_create_project_enum: invalid name format"
    )
    # Delete: missing 'name'
    check(
        call("r2000_delete_project_enum", {}),
        "r2000_delete_project_enum: missing 'name'"
    )
    # Apply: missing 'address'
    check(
        call("r2000_apply_enum_usage", {"name": "my_test_enum"}),
        "r2000_apply_enum_usage: missing 'address'"
    )

    # -----------------------------------------------------------------------
    # r2000_set_symbolic_offset & plain-label syntax validation
    # -----------------------------------------------------------------------
    check(
        call("r2000_set_symbolic_offset", {"expression": "$00FB + 1"}),
        "r2000_set_symbolic_offset: missing address and range",
    )
    check(
        call("r2000_set_symbolic_offset", {"address": 0x00FC}),
        "r2000_set_symbolic_offset: missing offset specification",
    )
    check(
        call(
            "r2000_set_symbolic_offset",
            {
                "address": 0x00FC,
                "start_address": 0x00FC,
                "end_address": 0x00FD,
                "offset": 1,
            },
        ),
        "r2000_set_symbolic_offset: mutually exclusive address and range",
    )
    check(
        call(
            "r2000_set_symbolic_offset",
            {"address": 0x00FC, "offset": 1, "scope": "global"},
        ),
        "r2000_set_symbolic_offset: invalid 'scope' value 'global'",
    )
    check(
        call(
            "r2000_set_symbolic_offset",
            {"address": 0x00FC, "offset": 1, "radix": "binary"},
        ),
        "r2000_set_symbolic_offset: invalid 'radix' value 'binary'",
    )
    check(
        call(
            "r2000_set_label_name",
            {"address": 0x1000, "name": "(corrupt_label)"},
        ),
        "r2000_set_label_name: invalid plain label syntax '(corrupt_label)'",
    )

    # -----------------------------------------------------------------------
    # tools/call with missing 'name'
    # -----------------------------------------------------------------------
    res = client.rpc("tools/call", {"arguments": {}})
    check(res, "tools/call: missing 'name' field")

    if all_pass:
        print("PASS: All malformed calls correctly returned errors.")
    else:
        print("FAIL: Some malformed calls did not return the expected error.")
        sys.exit(1)


def test_project_enums_crud(client: MCPClient) -> None:
    print("\nTesting project enums CRUD...")

    # 1. Create project enum
    print("- Creating enum 'my_test_enum'")
    variants = {
        "1": "STATE_INIT",
        "0x10": "STATE_RUN",
        "$20": "STATE_EXIT"
    }
    res = client.rpc("tools/call", {
        "name": "r2000_create_project_enum",
        "arguments": {
            "name": "my_test_enum",
            "description": "Test enum for verification",
            "variants": variants
        }
    })

    if res and "result" in res:
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        print(f"  Tool output: {text}")
        if "created successfully" in text:
            print("  PASS: Create enum")
        else:
            print("  FAIL: Create enum confirmation missing")
    else:
        print(f"  FAIL: Create enum request failed: {res}")
        return

    # 1a. List enums and confirm both built-in and newly created project enums appear
    print("- Listing enums via r2000_list_enums")
    list_res = client.rpc("tools/call", {
        "name": "r2000_list_enums",
        "arguments": {}
    })
    if list_res and "result" in list_res:
        list_text = list_res["result"].get("content", [{}])[0].get("text", "")
        entries = json.loads(list_text)
        by_name = {entry["name"]: entry for entry in entries}
        if "my_test_enum" in by_name and by_name["my_test_enum"].get("source") == "project" and by_name["my_test_enum"].get("mutable") is True:
            print(f"  PASS: r2000_list_enums returned {len(entries)} enum(s) including project enum 'my_test_enum'")
        else:
            print(f"  FAIL: r2000_list_enums missing 'my_test_enum' metadata: {by_name.get('my_test_enum')}")
    else:
        print(f"  FAIL: r2000_list_enums failed: {list_res}")

    # 1b. Apply enum usage
    print(f"- Applying enum 'my_test_enum' to ${BASE_ADDR:04X}")
    res = client.rpc("tools/call", {
        "name": "r2000_apply_enum_usage",
        "arguments": {
            "address": BASE_ADDR,
            "name": "my_test_enum"
        }
    })

    if res and "result" in res:
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        print(f"  Tool output: {text}")
        if "applied successfully" in text:
            print("  PASS: Apply enum usage")
        else:
            print("  FAIL: Apply enum usage confirmation missing")
    else:
        print(f"  FAIL: Apply enum usage request failed: {res}")
        return

    # 1c. Clear enum usage
    print(f"- Clearing enum usage at ${BASE_ADDR:04X}")
    res = client.rpc("tools/call", {
        "name": "r2000_apply_enum_usage",
        "arguments": {
            "address": BASE_ADDR
        }
    })

    if res and "result" in res:
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        print(f"  Tool output: {text}")
        if "cleared successfully" in text:
            print("  PASS: Clear enum usage")
        else:
            print("  FAIL: Clear enum usage confirmation missing")
    else:
        print(f"  FAIL: Clear enum usage request failed: {res}")
        return

    # 2. Update project enum (rename and add variants)
    print("- Updating enum 'my_test_enum' to 'my_new_enum'")
    new_variants = {
        "1": "STATE_INIT",
        "0x10": "STATE_RUN",
        "$20": "STATE_EXIT",
        "0xFF": "STATE_RESET"
    }
    res = client.rpc("tools/call", {
        "name": "r2000_update_project_enum",
        "arguments": {
            "name": "my_test_enum",
            "new_name": "my_new_enum",
            "description": "Updated description",
            "variants": new_variants
        }
    })

    if res and "result" in res:
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        print(f"  Tool output: {text}")
        if "updated successfully" in text:
            print("  PASS: Update enum")
        else:
            print("  FAIL: Update enum confirmation missing")
    else:
        print(f"  FAIL: Update enum request failed: {res}")
        return

    # 3. Delete project enum
    print("- Deleting enum 'my_new_enum'")
    res = client.rpc("tools/call", {
        "name": "r2000_delete_project_enum",
        "arguments": {
            "name": "my_new_enum",
            "force": True
        }
    })

    if res and "result" in res:
        content = res["result"].get("content", [])
        text = content[0].get("text", "") if content else ""
        print(f"  Tool output: {text}")
        if "deleted successfully" in text:
            print("  PASS: Delete enum")
        else:
            print("  FAIL: Delete enum confirmation missing")
    else:
        print(f"  FAIL: Delete enum request failed: {res}")
        return


def _require_tool_text(res: Mapping[str, Any] | None, label: str) -> str:
    if not res or "result" not in res:
        print(f"  FAIL: {label} request failed: {res}")
        sys.exit(1)
    content = res["result"].get("content", [])
    return content[0].get("text", "") if content else ""


def _parse_tool_json(text: str, label: str) -> object:
    try:
        return json.loads(text)
    except json.JSONDecodeError as err:
        print(f"  FAIL: Could not parse {label} JSON: {err}")
        sys.exit(1)


def test_set_symbolic_offset(client: MCPClient) -> None:
    print("\nTesting r2000_set_symbolic_offset...")
    zp_base = 0x00F8 if BASE_ADDR > 0x0100 else 0xFFF8
    zp_hi = zp_base + 1
    word_addr = BASE_ADDR + 0x30
    base_label = "mcp_verify_ptr"

    try:
        # 1. Create temporary base label and bind zp_hi -> mcp_verify_ptr + 1.
        res_lbl = client.rpc(
            "tools/call",
            {
                "name": "r2000_set_label_name",
                "arguments": {"address": zp_base, "name": base_label},
            },
        )
        _require_tool_text(res_lbl, f"set base label at ${zp_base:04X}")

        res_set = client.rpc(
            "tools/call",
            {
                "name": "r2000_set_symbolic_offset",
                "arguments": {
                    "address": zp_hi,
                    "expression": f"{base_label} + 1",
                    "scope": "address",
                    "radix": "decimal",
                },
            },
        )
        set_text = _require_tool_text(res_set, "r2000_set_symbolic_offset")
        if "Set global symbolic offset" not in set_text:
            print(f"  FAIL: Unexpected set response: {set_text}")
            sys.exit(1)
        print(f"  PASS: Tier 2 symbolic offset set ({set_text})")

        # 2. Read back via r2000_get_address_details (metadata.symbolic_offset).
        res_details = client.rpc(
            "tools/call",
            {
                "name": "r2000_get_address_details",
                "arguments": {"address": zp_hi},
            },
        )
        details_text = _require_tool_text(
            res_details, "r2000_get_address_details"
        )
        details = _parse_tool_json(details_text, "r2000_get_address_details")
        assert isinstance(details, dict)
        sym_meta = details.get("metadata", {}).get("symbolic_offset", {})
        if not (
            sym_meta.get("expression") == f"{base_label} + 1"
            and sym_meta.get("base_address") == zp_base
            and sym_meta.get("offset") == 1
            and sym_meta.get("scope") == "address"
        ):
            print(f"  FAIL: Unexpected metadata.symbolic_offset: {sym_meta}")
            sys.exit(1)
        print(
            "  PASS: r2000_get_address_details returned "
            f"metadata.symbolic_offset: {sym_meta}"
        )

        # 3. Read back via r2000_get_symbols (kind='derived', name=base_label).
        res_syms = client.rpc(
            "tools/call",
            {
                "name": "r2000_get_symbols",
                "arguments": {"kind": "derived", "name": base_label},
            },
        )
        syms_text = _require_tool_text(res_syms, "r2000_get_symbols")
        syms = _parse_tool_json(syms_text, "r2000_get_symbols")
        assert isinstance(syms, list)
        matched = [
            s
            for s in syms
            if s.get("address") == zp_hi
            and s.get("name") == f"{base_label} + 1"
            and s.get("kind") == "Derived"
            and s.get("base_address") == zp_base
            and s.get("offset") == 1
        ]
        if len(matched) != 1:
            print(f"  FAIL: Expected 1 derived symbol, got: {syms}")
            sys.exit(1)
        print(
            f"  PASS: r2000_get_symbols(kind='derived') returned {matched[0]}"
        )

        # 4. Exercise Tier 1 ('operand') on a temporary 2-byte address word.
        res_dt = client.rpc(
            "tools/call",
            {
                "name": "r2000_set_data_type",
                "arguments": {
                    "start_address": word_addr,
                    "end_address": word_addr + 1,
                    "data_type": "address",
                },
            },
        )
        _require_tool_text(res_dt, "r2000_set_data_type(address)")

        res_word_info = client.rpc(
            "tools/call",
            {
                "name": "r2000_get_address_details",
                "arguments": {"address": word_addr},
            },
        )
        word_text = _require_tool_text(
            res_word_info, "r2000_get_address_details(word_addr)"
        )
        word_info = _parse_tool_json(word_text, "word_addr details")
        assert isinstance(word_info, dict)
        raw_bytes = word_info.get("instruction", {}).get("bytes", [])
        raw_word = (
            (raw_bytes[0] | (raw_bytes[1] << 8)) if len(raw_bytes) >= 2 else 0
        )
        delta = 1 if raw_word == 0xFFFF else -1

        res_op = client.rpc(
            "tools/call",
            {
                "name": "r2000_set_symbolic_offset",
                "arguments": {
                    "address": word_addr,
                    "offset": delta,
                    "scope": "operand",
                },
            },
        )
        op_text = _require_tool_text(res_op, "Tier 1 r2000_set_symbolic_offset")
        if "Set operand symbolic offset" not in op_text:
            print(f"  FAIL: Unexpected Tier 1 set response: {op_text}")
            sys.exit(1)
        print(f"  PASS: Tier 1 operand symbolic offset set ({op_text})")

        # 5. Verify explicit Tier 2 clear confirmation before finally cleanup.
        res_clear = client.rpc(
            "tools/call",
            {
                "name": "r2000_set_symbolic_offset",
                "arguments": {
                    "address": zp_hi,
                    "expression": "",
                    "scope": "address",
                },
            },
        )
        clear_text = _require_tool_text(res_clear, "clear Tier 2 offset")
        if "Cleared global symbolic offset" not in clear_text:
            print(f"  FAIL: Unexpected clear response: {clear_text}")
            sys.exit(1)
        print("  PASS: Cleared Tier 2 symbolic offset and restored clean state")
    finally:
        client.rpc(
            "tools/call",
            {
                "name": "r2000_set_symbolic_offset",
                "arguments": {
                    "address": word_addr,
                    "expression": "",
                    "scope": "operand",
                },
            },
        )
        client.rpc(
            "tools/call",
            {
                "name": "r2000_set_data_type",
                "arguments": {
                    "start_address": word_addr,
                    "end_address": word_addr + 1,
                    "data_type": "undefined",
                },
            },
        )
        client.rpc(
            "tools/call",
            {
                "name": "r2000_set_symbolic_offset",
                "arguments": {
                    "address": zp_hi,
                    "expression": "",
                    "scope": "address",
                },
            },
        )
        client.rpc(
            "tools/call",
            {
                "name": "r2000_set_label_name",
                "arguments": {"address": zp_base, "name": ""},
            },
        )


def _create_overlay_region(
    client: MCPClient,
    start_offset: int,
    end_offset: int,
    name: str,
    pre_label: str | None = None,
) -> int:
    """Creates a relocated overlay region and returns its region ID."""
    arguments: dict[str, Any] = {
        "start_offset": start_offset,
        "end_offset": end_offset,
        "runtime_origin": _OVERLAY_ORIGIN,
        "name": name,
    }
    if pre_label is not None:
        arguments["pre_label"] = pre_label

    res = client.rpc(
        "tools/call",
        {"name": "r2000_set_region", "arguments": arguments},
    )
    payload = _parse_tool_json(
        _require_tool_text(res, f"create {name}"), f"create {name}"
    )
    if not isinstance(payload, dict):
        print(f"  FAIL: Expected dict payload for {name}, got {payload}")
        sys.exit(1)
    region_id = payload.get("id")
    if not isinstance(region_id, int):
        print(f"  FAIL: Expected integer region ID for {name}, got {payload}")
        sys.exit(1)
    return region_id


def _verify_regions_listed(
    client: MCPClient, expected_ids: AbstractSet[int]
) -> None:
    """Verifies `r2000_list_regions` includes every expected region ID."""
    res_list = client.rpc(
        "tools/call", {"name": "r2000_list_regions", "arguments": {}}
    )
    regions = _parse_tool_json(
        _require_tool_text(res_list, "r2000_list_regions"),
        "r2000_list_regions",
    )
    if not isinstance(regions, list):
        print(f"  FAIL: Expected list from r2000_list_regions, got {regions}")
        sys.exit(1)
    listed_ids = {
        entry.get("id") for entry in regions if isinstance(entry, dict)
    }
    if not (expected_ids <= listed_ids):
        print(f"  FAIL: Missing created regions {expected_ids} in {regions}")
        sys.exit(1)
    print(f"  PASS: r2000_list_regions returned {len(regions)} region(s)")


def _verify_ambiguous_overlay_rejected(
    client: MCPClient, expected_names: Iterable[str]
) -> None:
    """Verifies bare overlay addresses fail with -32602 and candidates."""
    res_ambig = client.rpc(
        "tools/call",
        {
            "name": "r2000_set_label_name",
            "arguments": {"address": _OVERLAY_ORIGIN, "name": "ambig_fail"},
        },
    )
    err = res_ambig.get("error") if isinstance(res_ambig, dict) else None
    msg = err.get("message", "") if isinstance(err, dict) else ""
    if (
        not isinstance(err, dict)
        or err.get("code") != _JSONRPC_INVALID_PARAMS
        or any(name not in msg for name in expected_names)
    ):
        print(
            "  FAIL: Expected -32602 ambiguity error with candidates, "
            f"got {res_ambig}"
        )
        sys.exit(1)
    print(
        f"  PASS: Bare ${_OVERLAY_ORIGIN:04X} rejected with "
        f"{_JSONRPC_INVALID_PARAMS} and candidate details"
    )


def _verify_disambiguated_overlay_labels(
    client: MCPClient,
    overlay_a_id: int,
    overlay_b_id: int,
    overlay_b_start: int,
) -> None:
    """Verifies setting, filtering, and rendering overlay labels."""
    res_lbl_a = client.rpc(
        "tools/call",
        {
            "name": "r2000_set_label_name",
            "arguments": {
                "address": _OVERLAY_ORIGIN,
                "region_id": overlay_a_id,
                "name": "e2e_r1_entry",
            },
        },
    )
    _require_tool_text(res_lbl_a, "set label in first overlay by region_id")

    res_lbl_b = client.rpc(
        "tools/call",
        {
            "name": "r2000_set_label_name",
            "arguments": {"offset": overlay_b_start, "name": "e2e_r2_entry"},
        },
    )
    _require_tool_text(res_lbl_b, "set label in second overlay by offset")

    res_syms = client.rpc(
        "tools/call",
        {"name": "r2000_get_symbols", "arguments": {"region_id": overlay_b_id}},
    )
    syms_b = _parse_tool_json(
        _require_tool_text(res_syms, "r2000_get_symbols"),
        "r2000_get_symbols",
    )
    if not isinstance(syms_b, list):
        print(f"  FAIL: Expected symbol list for R{overlay_b_id}, got {syms_b}")
        sys.exit(1)
    names_b = {s.get("name") for s in syms_b if isinstance(s, dict)}
    if "e2e_r2_entry" not in names_b or "e2e_r1_entry" in names_b:
        print(
            f"  FAIL: Expected only e2e_r2_entry in R{overlay_b_id}, "
            f"got {syms_b}"
        )
        sys.exit(1)

    res_disasm = client.rpc("resources/read", {"uri": "disassembly://current"})
    contents = (
        res_disasm.get("result", {}).get("contents") or []
        if isinstance(res_disasm, dict)
        else []
    )
    first_item = (
        contents[0] if contents and isinstance(contents[0], dict) else {}
    )
    disasm_text = first_item.get("text", "")
    required_tokens = (
        f"${_OVERLAY_ORIGIN:04X}",
        "e2e_r1_entry",
        "e2e_r2_entry",
    )
    if any(token not in disasm_text for token in required_tokens):
        print(
            "  FAIL: disassembly://current missing relocated "
            f"${_OVERLAY_ORIGIN:04X} lines or overlay labels"
        )
        sys.exit(1)
    print(
        "  PASS: Disambiguated labels visible in r2000_get_symbols and "
        "disassembly://current"
    )


def _verify_target_region_pinning(
    client: MCPClient, base_addr: int, region_id: int
) -> None:
    """Verifies pinning and clearing `target_region` on a Base Space site."""
    res_pin = client.rpc(
        "tools/call",
        {
            "name": "r2000_set_target_region",
            "arguments": {"address": base_addr, "target_region": region_id},
        },
    )
    pin_text = _require_tool_text(res_pin, "pin target_region")
    if f"R{region_id}" not in pin_text:
        print(f"  FAIL: Unexpected pin response: {pin_text}")
        sys.exit(1)

    res_unpin = client.rpc(
        "tools/call",
        {
            "name": "r2000_set_target_region",
            "arguments": {"address": base_addr, "target_region": "clear"},
        },
    )
    unpin_text = _require_tool_text(res_unpin, "clear target_region")
    if "Cleared target region pin" not in unpin_text:
        print(f"  FAIL: Unexpected unpin response: {unpin_text}")
        sys.exit(1)
    print("  PASS: r2000_set_target_region pinned and cleared cleanly")


def _remove_overlay_region(client: MCPClient, region_id: int) -> None:
    """Removes a test overlay region and verifies the MCP acknowledgement."""
    res_rm = client.rpc(
        "tools/call",
        {"name": "r2000_remove_region", "arguments": {"region_id": region_id}},
    )
    _require_tool_text(res_rm, f"remove R{region_id}")


def _cleanup_regions_best_effort(
    client: MCPClient,
    label_offsets: Iterable[int],
    remaining_ids: Sequence[int],
) -> None:
    """Performs best-effort teardown without masking prior test failures."""
    for offset in label_offsets:
        client.rpc(
            "tools/call",
            {
                "name": "r2000_set_label_name",
                "arguments": {"offset": offset, "name": ""},
            },
        )
    for region_id in reversed(remaining_ids):
        client.rpc(
            "tools/call",
            {
                "name": "r2000_remove_region",
                "arguments": {"region_id": region_id},
            },
        )


def test_address_regions_e2e(
    client: MCPClient, binary_info: BinaryInfo
) -> None:
    """Runs end-to-end checks for address regions, overlays, and pinning."""
    print(
        "\nTesting Address Regions E2E "
        "(CRUD, ambiguity, resources, pinning)..."
    )
    if binary_info.size < _MIN_REGION_TEST_BINARY_SIZE:
        print(
            f"  FAIL: Binary too small ({binary_info.size} bytes) for "
            "region E2E test"
        )
        sys.exit(1)

    overlay_a_start = binary_info.size - (2 * _OVERLAY_SIZE)
    overlay_a_end = binary_info.size - _OVERLAY_SIZE
    overlay_b_start = binary_info.size - _OVERLAY_SIZE
    overlay_b_end = binary_info.size
    created_ids: list[int] = []

    try:
        overlay_a_id = _create_overlay_region(
            client,
            overlay_a_start,
            overlay_a_end,
            "e2e_overlay_1",
            pre_label="e2e_r1_src",
        )
        created_ids.append(overlay_a_id)
        overlay_b_id = _create_overlay_region(
            client, overlay_b_start, overlay_b_end, "e2e_overlay_2"
        )
        created_ids.append(overlay_b_id)
        print(
            f"  PASS: Created R{overlay_a_id} and R{overlay_b_id} "
            f"both at ${_OVERLAY_ORIGIN:04X}"
        )

        _verify_regions_listed(client, {overlay_a_id, overlay_b_id})
        _verify_ambiguous_overlay_rejected(
            client, ("e2e_overlay_1", "e2e_overlay_2")
        )
        _verify_disambiguated_overlay_labels(
            client, overlay_a_id, overlay_b_id, overlay_b_start
        )
        _verify_target_region_pinning(
            client, binary_info.origin, overlay_a_id
        )

        for lbl_offset in (overlay_a_start, overlay_b_start):
            res_clear = client.rpc(
                "tools/call",
                {
                    "name": "r2000_set_label_name",
                    "arguments": {"offset": lbl_offset, "name": ""},
                },
            )
            _require_tool_text(res_clear, f"clear label at +{lbl_offset}")
        while created_ids:
            region_id = created_ids.pop()
            _remove_overlay_region(client, region_id)
    finally:
        _cleanup_regions_best_effort(
            client, (overlay_a_start, overlay_b_start), created_ids
        )


def test_unpack_binary(client: MCPClient) -> None:
    print("\nTesting r2000_unpack_binary...")
    res = client.rpc("tools/call", {
        "name": "r2000_unpack_binary",
        "arguments": {}
    })
    # Since the default project binary is not compressed, unpack should fail and return a clear error
    if res and "error" in res:
        print(f"  PASS: unpack failed as expected with error: {res['error']['message']}")
    else:
        print(f"  FAIL: expected unpack to fail and return an error, got: {res}")


def test_discover_and_subscriptions_2026_07_28() -> None:
    print("\nTesting MCP 2026-07-28 server/discover & subscriptions/listen...")
    req_meta = {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {
            "name": "verify_mcp",
            "version": "1.0"
        },
        "io.modelcontextprotocol/clientCapabilities": {}
    }
    headers = {
        "Accept": "application/json, text/event-stream",
        "Content-Type": "application/json",
        "MCP-Protocol-Version": "2026-07-28"
    }

    # 1. Verify server/discover returns tools & resources capabilities and instructions
    discover_payload = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "server/discover",
        "params": {
            "_meta": req_meta
        }
    }
    discover_msg = None
    with requests.post(
        BASE_URL,
        json=discover_payload,
        headers={**headers, "Mcp-Method": "server/discover"},
        stream=True,
        timeout=5,
    ) as resp:
        resp.raise_for_status()
        for line in resp.iter_lines():
            if line:
                decoded = line.decode("utf-8")
                if decoded.startswith("data:"):
                    discover_msg = json.loads(decoded[5:].strip())
                    break

    if not discover_msg or "result" not in discover_msg:
        print(f"  FAIL: server/discover returned invalid response: {discover_msg}")
        sys.exit(1)

    res = discover_msg["result"]
    caps = res.get("capabilities", {})
    if "tools" not in caps or "resources" not in caps:
        print(f"  FAIL: server/discover missing tools/resources capabilities: {caps}")
        sys.exit(1)
    if not res.get("instructions"):
        print(f"  FAIL: server/discover missing instructions: {res}")
        sys.exit(1)
    print("  PASS: server/discover advertised tools, resources, and instructions")

    # 2. Verify subscriptions/listen returns 200 OK SSE acknowledgement (not 404)
    sub_payload = {
        "jsonrpc": "2.0",
        "id": 2,
        "method": "subscriptions/listen",
        "params": {
            "_meta": req_meta,
            "notifications": {
                "toolsListChanged": True
            }
        }
    }
    ack_msg = None
    with requests.post(
        BASE_URL,
        json=sub_payload,
        headers={**headers, "Mcp-Method": "subscriptions/listen"},
        stream=True,
        timeout=5,
    ) as sub_resp:
        if sub_resp.status_code != 200:
            print(
                f"  FAIL: subscriptions/listen returned HTTP {sub_resp.status_code}"
            )
            sys.exit(1)

        for line in sub_resp.iter_lines():
            if line:
                decoded = line.decode("utf-8")
                if decoded.startswith("data:"):
                    ack_msg = json.loads(decoded[5:].strip())
                    break

    if not ack_msg or ack_msg.get("method") != "notifications/subscriptions/acknowledged":
        print(f"  FAIL: subscriptions/listen did not send acknowledgment notification: {ack_msg}")
        sys.exit(1)
    print("  PASS: subscriptions/listen acknowledged over SSE stream")


def test_decode_basic(client: MCPClient) -> None:
    """Verifies r2000_decode_basic parameter validation and error handling."""
    print("Testing r2000_decode_basic...")
    invalid_cases = (
        ("out-of-bounds end_offset", {"offset": 0, "end_offset": 999999}),
        ("inverted end_offset", {"offset": 10, "end_offset": 5}),
        ("unknown region_id", {"region_id": 9999}),
    )
    for description, arguments in invalid_cases:
        response = client.rpc(
            "tools/call",
            {"name": "r2000_decode_basic", "arguments": arguments},
        )
        error = response.get("error") if isinstance(response, dict) else None
        if not error or error.get("code") != _JSONRPC_INVALID_PARAMS:
            print(
                f"  FAIL: expected -32602 for {description}: {response}"
            )
            sys.exit(1)
    print("  PASS: r2000_decode_basic validated arguments cleanly")


def main() -> None:
    """Runs the end-to-end MCP verification suite."""
    test_discover_and_subscriptions_2026_07_28()
    client = MCPClient()
    client.start()
    binary_info = detect_base_address(client)

    test_list_tools(client)
    test_list_resources(client)
    test_set_label(client)
    test_set_comment(client)
    test_set_data_type(client)
    test_set_symbolic_offset(client)
    test_read_region(client)
    test_read_selected(client)
    test_get_binary_info(client)
    test_get_disassembly_cursor(client)
    test_jump_to_address(client)
    test_misc_tools(client)
    test_search_disassembly(client)
    test_toggle_splitter(client)
    test_add_scope(client)
    test_undo_redo(client)
    test_batch_execute(client)
    test_malformed_calls(client)
    test_project_enums_crud(client)
    test_address_regions_e2e(client, binary_info)
    test_decode_basic(client)
    test_unpack_binary(client)


if __name__ == "__main__":
    main()
