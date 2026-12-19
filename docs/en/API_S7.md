# S7 client (`aoba-protocol::s7`)

Siemens S7-300/400/1200/1500 communication lives in the `aoba-protocol` crate,
not in the `aoba` binary. It is intended to be the single S7 implementation in
the Celestia family: `evernight` is being migrated onto it and currently still
vendors its own copy of `snap7-client`; once that migration lands, everything
downstream of evernight gets S7 from here.

## Two layers

The module ships two protocol generations behind one feature gate:

| Layer | What it speaks | Feature |
|---|---|---|
| Classic S7comm | S7-300/400 and the S7-1200/1500 data path — DB/area/bit reads and writes, block upload/download, PLC control, SZL, clock | always on |
| S7CommPlus | S7-1500 only, TLS-wrapped | `s7-plus` (off by default) |

The default build carries **no** `rustls`, `tokio-rustls`, or `aws-lc-rs`.
Enabling `s7-plus` is what pulls the TLS stack in.

## Dependency

```toml
[dependencies]
aoba-protocol = "0.2"

# only if you need S7-1500 S7CommPlus:
# aoba-protocol = { version = "0.2", features = ["s7-plus"] }
```

## Connecting

The client negotiates the ISO-on-TCP (TPKT/COTP) handshake and the S7 PDU size
for you. `rack` and `slot` derive the remote TSAP internally
(`((rack & 0x07) << 5) | (slot & 0x1F)`), so no hand-written COTP frame is
needed for probing or connecting.

```rust,no_run
use aoba_protocol::s7::{ConnectParams, S7Client};
use std::time::Duration;

# async fn run() -> Result<(), Box<dyn std::error::Error>> {
let params = ConnectParams {
    rack: 0,
    slot: 1, // 0 for many S7-1200/1500 CPUs, 2 for classic S7-300 racks
    pdu_size: 480,
    connect_timeout: Duration::from_secs(5),
    request_timeout: Duration::from_secs(10),
};

let addr = "192.0.2.10:102".parse()?;
let client = S7Client::connect(addr, params).await?;
# Ok(())
# }
```

`ConnectParams::default()` is `rack = 0`, `slot = 1`.

## Reading and writing

All methods are `async` — there is no blocking wrapper to thread through
`spawn_blocking`.

- `db_read(db, start, length)` / `db_write(db, start, data)` — data blocks
- `read_area(area, db_number, start, count, transport)` / `write_area(...)` — any area
- `read_multi_vars(&[MultiReadItem])` / `write_multi_vars(&[MultiWriteItem])` — batched
- `ab_read` / `ab_write` (outputs), `mb_read` / `mb_write` (merkers),
  `ib_read` / `ib_write` (inputs), `tm_read` / `tm_write` (timers),
  `ct_read` / `ct_write` (counters)
- `read_szl` / `read_szl_list` — system diagnostic data
- `read_clock` / `set_clock` / `set_clock_to_now`

## Block and PLC operations

- `list_blocks` / `list_blocks_of_type` / `upload_all_blocks`
- `download` (write a compiled block to the PLC) / `create_db` / `delete_block`
- `plc_stop` / `plc_hot_start` / `plc_cold_start`
- `get_plc_status` / `get_cpu_info` / `get_order_code` / `memory_reset`

## Truncated responses are reported, never smoothed over

The Modbus side of this crate and the S7 side share one principle: a short
batch must be distinguishable from a complete one at the type level. S7 reads
return the exact byte range requested or an error; the Modbus parser returns
`ParsedRegisters { values, expected, missing, complete }` so a truncated slave
response raises a structured quality warning instead of a silently short
value list.

## Licence and provenance

The `s7` module is derived from [`snap7-client`](https://github.com/cool0looc/rs-snap7)
0.1.7 (MIT). The upstream licence text is preserved verbatim in
`packages/aoba-protocol/LICENSE-MIT-snap7-client`, and the crate itself is
distributed under SySL-1.0.
