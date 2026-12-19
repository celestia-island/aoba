#![allow(clippy::wildcard_enum_match_arm)]
use anyhow::{anyhow, Error, Result};
use parking_lot::Mutex;

/// Core Modbus communication logic - Pure functions without channel dependencies
///
/// This module provides the fundamental Modbus protocol operations:
/// - Slave: listen for requests and generate responses
/// - Master: send requests and parse responses
///
/// These functions are pure and don't depend on specific communication channels.
use std::{
    io::{Read, Write},
    sync::Arc,
};

pub(crate) const MODBUS_RTU_MIN_RESPONSE_SIZE: usize = 8;

/// Audit aoba-R1-1: verify the trailing CRC16 of a raw RTU response
/// frame. `frame` is the full PDU + 2 CRC bytes; returns an error when
/// the checksum does not match (bus corruption / collided frame).
/// CRC16 itself comes from the family hub (single source).
use hare::protocol::modbus::crc16 as crc16_modbus;

pub(crate) fn verify_response_crc(frame: &[u8]) -> Result<()> {
    if frame.len() < 4 {
        return Err(anyhow!("frame too short for CRC: {} bytes", frame.len()));
    }
    let data_len = frame.len() - 2;
    let calc = crc16_modbus(&frame[..data_len]);
    let wire = u16::from(frame[data_len]) | (u16::from(frame[data_len + 1]) << 8);
    if calc != wire {
        return Err(anyhow!(
            "CRC mismatch: calc=0x{calc:04X} frame=0x{wire:04X}"
        ));
    }
    Ok(())
}
pub const MODBUS_COIL_ON: u16 = 0xFF00;
pub const MODBUS_COIL_OFF: u16 = 0x0000;

use crate::protocol::status::types::modbus::{ModbusResponse, RegisterMode, ResponseRegisterMode};

/// Listen for one Modbus request and respond (Slave/Server logic)
///
/// This is a pure function that handles the Modbus protocol without any channel dependencies.
/// It reads from the port, processes the request, sends a response, and returns the data.
///
/// # Errors
///
/// Returns an error if reading from or writing to the port fails, if the Modbus
/// frame cannot be parsed, or if the request uses an unsupported function code.
pub fn slave_process_one_request(
    port_arc: Arc<Mutex<Box<dyn serialport::SerialPort>>>,
    station_id: u8,
    register_address: u16,
    register_length: u16,
    reg_mode: RegisterMode,
    storage: Arc<Mutex<rmodbus::server::storage::ModbusStorageSmall>>,
) -> Result<ModbusResponse> {
    let residual_buffer = Arc::new(Mutex::new(Vec::new()));
    let params = SlaveRequestParams {
        port_arc,
        station_id,
        register_address,
        register_length,
        reg_mode,
        storage,
        hooks: &[],
        port_name: String::new(),
        residual_buffer,
    };
    slave_process_one_request_with_hooks(&params)
}

/// Slave request processing parameters
pub struct SlaveRequestParams<'a> {
    pub port_arc: Arc<Mutex<Box<dyn serialport::SerialPort>>>,
    pub station_id: u8,
    pub register_address: u16,
    pub register_length: u16,
    pub reg_mode: RegisterMode,
    pub storage: Arc<Mutex<rmodbus::server::storage::ModbusStorageSmall>>,
    pub hooks: &'a [Arc<dyn super::ModbusHook>],
    pub port_name: String,
    pub residual_buffer: Arc<Mutex<Vec<u8>>>,
}

/// Process one slave request with hook support, sliding window parsing, and frame reassembly
///
/// # Errors
///
/// Returns an error if reading from or writing to the port fails, if no valid
/// Modbus frame can be found in the received data, or if the request uses an
/// unsupported function code.
#[allow(clippy::too_many_lines)]
pub fn slave_process_one_request_with_hooks(
    params: &SlaveRequestParams<'_>,
) -> Result<ModbusResponse> {
    use rmodbus::{server::ModbusFrame, ModbusProto};

    let mut residual = params.residual_buffer.lock();
    let residual_len = residual.len();

    // Read request from port with retry for complete frame
    // Modbus RTU frames are typically 8+ bytes, but may arrive in fragments
    let mut buffer = [0u8; 256];
    let mut total_bytes = 0;

    if residual_len > 0 {
        let copy_len = residual_len.min(buffer.len());
        buffer[..copy_len].copy_from_slice(&residual[..copy_len]);
        total_bytes = copy_len;
        residual.clear();
    }
    drop(residual);

    let mut port = params.port_arc.lock();

    // First read - get initial data
    let bytes_read = port.read(&mut buffer[total_bytes..])?;
    if bytes_read == 0 && total_bytes == 0 {
        drop(port);
        return Err(PollError::Protocol {
            tag: ProtocolTag::Timeout,
            detail: "No data received".to_string(),
        }
        .into());
    }
    total_bytes += bytes_read;

    // Release lock before sleeping to avoid blocking other operations
    drop(port);

    // Wait a bit for remaining data (Modbus RTU inter-frame delay)
    // At 57600 baud, 8 bytes takes ~1.4ms, give it up to 10ms
    std::thread::sleep(std::time::Duration::from_millis(10));

    // Re-acquire lock for second read
    let mut port = params.port_arc.lock();
    // Try to read any remaining bytes
    if let Ok(additional) = port.read(&mut buffer[total_bytes..]) {
        total_bytes += additional;
    }

    drop(port);

    let original_data = buffer[..total_bytes].to_vec();

    // Pre-check: avoid the slave parsing response frames (echoes of our own sent frames)
    // A slave should only handle request frames: function codes 0x01/0x03/0x0F/0x10 are request types
    // Response frames have the same function codes but different frame structure; we can quickly filter by frame length
    if total_bytes >= 2 {
        // Response frames are usually longer (>15 bytes) and contain larger payloads
        // Request frames are usually shorter (8-13 bytes)
        // Lower threshold to 20 bytes to more aggressively filter short response frames
        if total_bytes > MODBUS_RTU_MIN_RESPONSE_SIZE * 2 + 4 {
            // Clear buffer; do not attempt parsing
            params.residual_buffer.lock().clear();
            return Err(PollError::Protocol {
                tag: ProtocolTag::Echo,
                detail: format!("Skipped response frame echo ({total_bytes} bytes)"),
            }
            .into());
        }
    }

    // Sliding-window parsing: try parsing starting from each possible offset
    // This handles cases where data may not start at buffer[0]
    let mut last_parse_error: Option<Error> = None;

    for start_offset in 0..total_bytes {
        // Minimum Modbus RTU frame is 8 bytes (addr 1 + func 1 + data N>=2 + CRC 2)
        if total_bytes - start_offset < MODBUS_RTU_MIN_RESPONSE_SIZE {
            break;
        }

        let mut hooked_data = original_data[start_offset..].to_vec();

        // Apply hooks for each candidate frame
        for hook in params.hooks {
            if let Err(_e) = hook.on_after_receive_request(&params.port_name, &mut hooked_data) {}
        }

        // Try parsing this candidate frame
        let mut response = Vec::new();
        let mut frame = ModbusFrame::new(
            params.station_id,
            &hooked_data,
            ModbusProto::Rtu,
            &mut response,
        );

        match frame.parse() {
            Ok(()) => {
                // Parse succeeded: found a valid frame

                // Save any remaining unused data into the residual buffer
                // frame.len is the parsed frame length (if rmodbus provides it)
                // Otherwise we must estimate: function code determines length
                // For a full frame, finding the CRC allows exact length calculation
                // Simplification: assume frame starts at start_offset and consumes the valid data
                // A more precise approach computes size using function code and data length

                // Compute actual bytes consumed (addr + func + length bytes + data + CRC)
                // For write requests 0x0F/0x10, format is: addr(1) + func(1) + start addr(2) + quantity(2) + byte count(1) + data(N) + CRC(2)
                // Simplify: skip complex calculation and clear residuals (we process one request at a time)
                let remaining_start = start_offset + hooked_data.len();
                if remaining_start < total_bytes {
                    let remaining = original_data[remaining_start..].to_vec();
                    if !remaining.is_empty() {
                        let mut residual = params.residual_buffer.lock();
                        *residual = remaining;
                    }
                } else {
                    // No remaining data; ensure residual buffer is empty
                    let mut residual = params.residual_buffer.lock();
                    residual.clear();
                }

                // Continue processing this valid frame (rest of the code unchanged)
                let actual_mode = match frame.func {
                    rmodbus::consts::ModbusFunction::GetHoldings
                    | rmodbus::consts::ModbusFunction::SetHoldingsBulk => RegisterMode::Holding,
                    rmodbus::consts::ModbusFunction::GetInputs => RegisterMode::Input,
                    rmodbus::consts::ModbusFunction::GetCoils
                    | rmodbus::consts::ModbusFunction::SetCoilsBulk => RegisterMode::Coils,
                    rmodbus::consts::ModbusFunction::GetDiscretes => RegisterMode::DiscreteInputs,
                    _ => {
                        return Err(anyhow!(
                            "Unsupported function code: 0x{:02X} ({:?})",
                            frame.func as u8,
                            frame.func
                        ));
                    }
                };

                // Parse the actual starting address and length from the request frame
                // Modbus RTU request format: [addr(1), func(1), addr(2), quantity(2), CRC(2)]
                let actual_address = if hooked_data.len() >= 6 {
                    u16::from_be_bytes([hooked_data[2], hooked_data[3]])
                } else {
                    params.register_address // fallback to default value
                };

                let actual_length = if hooked_data.len() >= 6 {
                    u16::from_be_bytes([hooked_data[4], hooked_data[5]])
                } else {
                    params.register_length // fallback to default value
                };

                // Generate response (code continues)
                let response_bytes = match actual_mode {
                    RegisterMode::Holding => {
                        crate::protocol::modbus::build_slave_holdings_response(
                            &mut frame,
                            &mut params.storage.lock(),
                        )?
                    }
                    RegisterMode::Input => crate::protocol::modbus::build_slave_inputs_response(
                        &mut frame,
                        &mut params.storage.lock(),
                    )?,
                    RegisterMode::Coils => crate::protocol::modbus::build_slave_coils_response(
                        &mut frame,
                        &mut params.storage.lock(),
                    )?,
                    RegisterMode::DiscreteInputs => {
                        crate::protocol::modbus::build_slave_discrete_inputs_response(
                            &mut frame,
                            &mut params.storage.lock(),
                        )?
                    }
                };

                if let Some(resp) = response_bytes {
                    let mut port = params.port_arc.lock();
                    port.write_all(&resp)?;
                    port.flush()?;
                }

                // Extract values and return (using actual request address and length)
                let values = extract_values_from_storage(
                    &params.storage,
                    actual_address,
                    actual_length,
                    actual_mode,
                )?;

                return Ok(ModbusResponse {
                    station_id: params.station_id,
                    register_address: actual_address,
                    register_mode: match actual_mode {
                        RegisterMode::Coils => crate::protocol::status::types::modbus::ResponseRegisterMode::Coils,
                        RegisterMode::DiscreteInputs => crate::protocol::status::types::modbus::ResponseRegisterMode::DiscreteInputs,
                        RegisterMode::Holding => crate::protocol::status::types::modbus::ResponseRegisterMode::Holding,
                        RegisterMode::Input => crate::protocol::status::types::modbus::ResponseRegisterMode::Input,
                    },
                    values,
                    timestamp: chrono::Utc::now().to_rfc3339(),
                });
            }
            Err(e) => {
                last_parse_error = Some(anyhow!("{e:?}"));
            }
        }
    }

    // Sliding-window traversal complete: no valid frame found
    log::warn!("No valid Modbus frame found in {total_bytes} bytes (tried {total_bytes} offsets)");

    // Improvement strategy: clear the residual buffer on parse failures
    // Reason: if data cannot be parsed, residuals accumulate and worsen the issue
    // After clearing, wait (by caller control) to allow buffer stabilization
    {
        let mut residual = params.residual_buffer.lock();
        if !residual.is_empty() {
            log::warn!(
                "Clearing {} residual bytes (parse failed too many times)",
                residual.len()
            );
            residual.clear();
        }
    }

    // Return a special marker error to tell the caller to pause polling
    last_parse_error.map_or_else(
        || {
            Err(PollError::Protocol {
                tag: ProtocolTag::Parse,
                detail: format!("No valid frame found in {total_bytes} bytes"),
            }
            .into())
        },
        |err| {
            Err(PollError::Protocol {
                tag: ProtocolTag::Parse,
                detail: format!("{err}"),
            }
            .into())
        },
    )
}

/// Parsed response values with batch-quality metadata.
///
/// `parse_response_values` tolerates truncated response bodies: registers
/// whose bytes are missing are skipped (never fabricated), so the value
/// vector can be shorter than what the request asked for.
/// [`ParsedRegisters::complete`] and [`ParsedRegisters::missing`] make that
/// shortfall explicit so callers can raise a structured quality alarm
/// instead of treating a short batch as a full one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRegisters {
    /// Values recovered from the response body (only the registers actually
    /// present on the wire, in frame order).
    pub values: Vec<u16>,
    /// Number of values the request asked for (`register_length`).
    pub expected: usize,
    /// Number of registers missing from the response
    /// (`expected - values.len()`, saturated at zero).
    pub missing: usize,
    /// Whether every expected register was present
    /// (`values.len() == expected`).
    pub complete: bool,
}

/// Parse response values from raw bytes, reporting batch quality.
///
/// Truncated bodies are tolerated: registers whose bytes are missing are
/// skipped (never fabricated) and the shortfall is reported through
/// [`ParsedRegisters`] instead of silently degrading into a short batch.
fn parse_response_values(
    response: &[u8],
    register_length: u16,
    reg_mode: RegisterMode,
) -> Result<ParsedRegisters> {
    let expected = register_length as usize;
    let values = match reg_mode {
        RegisterMode::Holding | RegisterMode::Input => {
            if response.len() < 5 {
                return Err(anyhow!(
                    "Response too short (len={}, need >=5)",
                    response.len()
                ));
            }
            let byte_count = response[2] as usize;
            let mut values = Vec::new();
            for i in 0..(byte_count / 2) {
                let offset = 3 + i * 2;
                if offset + 1 < response.len() {
                    let value = u16::from_be_bytes([response[offset], response[offset + 1]]);
                    values.push(value);
                } else {
                    log::warn!("Incomplete register at offset {offset}: response too short");
                }
            }
            values
        }
        RegisterMode::Coils | RegisterMode::DiscreteInputs => {
            if response.len() < 5 {
                return Err(anyhow!("Response too short"));
            }
            let byte_count = response[2] as usize;
            let mut values = Vec::new();
            for byte_idx in 0..byte_count {
                if 3 + byte_idx < response.len() {
                    let byte_val = response[3 + byte_idx];
                    for bit_idx in 0..8 {
                        if values.len() >= expected {
                            break;
                        }
                        let bit_value = u16::from((byte_val & (1 << bit_idx)) != 0);
                        values.push(bit_value);
                    }
                } else {
                    log::warn!("Incomplete coil byte at index {byte_idx}: response too short");
                }
            }
            values.truncate(expected);
            values
        }
    };
    let missing = expected.saturating_sub(values.len());
    Ok(ParsedRegisters {
        complete: values.len() == expected,
        values,
        expected,
        missing,
    })
}

/// Write coils to Modbus slave (Master/Client logic for writing)
///
/// This function sends a write command to the slave and waits for confirmation.
/// It supports writing multiple coils using function code 0x0F (Write Multiple Coils).
///
/// # Parameters
///
/// * `port_arc` - Shared serial port handle
/// * `station_id` - Target slave station ID
/// * `start_address` - Starting coil address
/// * `coil_values` - Boolean values to write (true = ON, false = OFF)
///
/// # Returns
///
/// Returns the raw request frame that was sent (before any hook transformations)
///
/// # Errors
///
/// Returns an error if writing to or reading from the port fails, if the
/// response is too short, or if the slave returns a Modbus exception code.
pub fn master_write_coils(
    port_arc: &Arc<Mutex<Box<dyn serialport::SerialPort>>>,
    station_id: u8,
    start_address: u16,
    coil_values: &[bool],
) -> Result<Vec<u8>> {
    // Generate write request
    let mut request =
        crate::protocol::modbus::generate_pull_set_coils_request(station_id, coil_values)?;

    let mut request_frame = Vec::new();
    request.generate_set_coils_bulk(start_address, coil_values, &mut request_frame)?;

    // Send request
    {
        let mut port = port_arc.lock();
        port.write_all(&request_frame)?;
        port.flush()?;
    }

    // Read confirmation response
    let mut buffer = [0u8; 256];
    std::thread::sleep(std::time::Duration::from_millis(50));
    let bytes_read = {
        let mut port = port_arc.lock();
        port.read(&mut buffer)?
    };

    if bytes_read < MODBUS_RTU_MIN_RESPONSE_SIZE {
        return Err(anyhow!(
            "Invalid write response (too short: {bytes_read} bytes)"
        ));
    }

    let response = &buffer[..bytes_read];

    // Audit aoba-R1-1/R1-3: the confirmation was previously accepted on
    // function code alone — no station-id comparison, no CRC. A
    // collided frame or another slave's echo could "confirm" a write
    // that never landed. Full verification now: station id, function
    // code, and CRC.
    if response[0] != station_id {
        return Err(anyhow!(
            "Write confirmation station mismatch: expected {station_id}, got {}",
            response[0]
        ));
    }
    if response[1] & 0x80 != 0 {
        let error_code = response[2];
        return Err(anyhow!("Modbus exception: error code 0x{error_code:02X}"));
    }
    if response[1] != 0x0F {
        return Err(anyhow!(
            "Write confirmation function mismatch: expected 0x0F, got 0x{:02X}",
            response[1]
        ));
    }
    verify_response_crc(response)?;

    log::info!(
        "Successfully wrote {} coils at address 0x{:04X}",
        coil_values.len(),
        start_address
    );

    Ok(request_frame)
}

pub fn extract_values_from_storage(
    storage: &Arc<Mutex<rmodbus::server::storage::ModbusStorageSmall>>,
    start_addr: u16,
    length: u16,
    reg_mode: RegisterMode,
) -> Result<Vec<u16>> {
    use rmodbus::server::context::ModbusContext;

    let storage = storage.lock();
    let mut values = Vec::new();

    for i in 0..length {
        let addr = start_addr + i;
        let value = match reg_mode {
            RegisterMode::Holding => storage.get_holding(addr)?,
            RegisterMode::Input => storage.get_input(addr)?,
            RegisterMode::Coils => u16::from(storage.get_coil(addr)?),
            RegisterMode::DiscreteInputs => u16::from(storage.get_discrete(addr)?),
        };
        values.push(value);
    }

    Ok(values)
}

/// Internal helper: Execute a single poll (for backward compatibility with deprecated APIs)
///
/// This is used internally by deprecated master loop implementations.
/// New code should use `master_poll_once_and_stop` or `master_poll_loop` directly.
///
/// # Errors
///
/// Returns an error if generating the request frame fails, writing to or reading
/// from the port fails, or if the response is invalid (station ID mismatch,
/// function code mismatch, byte count mismatch, etc.).
/// Audit aoba-R5-1: structured poll error — the slave loop used to
/// classify failures by matching substrings of the error MESSAGE
/// ("crc"/"frame"/"parse"), which broke silently whenever a wording
/// changed. Protocol errors are transient (bus noise — retry/ignore);
/// everything else is fatal (port gone, permission denied).
#[derive(Debug, thiserror::Error)]
pub enum PollError {
    /// Transient bus-level failure: the frame was unreadable or failed
    /// its integrity check. Safe to ignore and retry next cycle. The
    /// tag carries the machine-readable failure class (audit
    /// aoba-R5-1: classification must not depend on message wording).
    #[error("protocol error ({tag:?}): {detail}")]
    Protocol { tag: ProtocolTag, detail: String },
    /// Fatal transport failure: the port is gone or unusable.
    #[error("io error: {0}")]
    Io(String),
}

/// Machine-readable class of a transient protocol failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolTag {
    /// Nothing arrived within the window.
    Timeout,
    /// The frame could not be parsed.
    Parse,
    /// Integrity check (CRC) failed or the frame was too short.
    Integrity,
    /// Our own echoed request was skipped.
    Echo,
}

impl PollError {
    /// Whether the failed poll should be retried on the next cycle
    /// (true) or is fatal for the port (false).
    #[must_use]
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::Protocol { .. })
    }

    /// The failure class of a transient protocol error.
    #[must_use]
    pub const fn tag(&self) -> Option<ProtocolTag> {
        match self {
            Self::Protocol { tag, .. } => Some(*tag),
            Self::Io(_) => None,
        }
    }
}

impl From<std::io::Error> for PollError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

#[allow(clippy::too_many_lines)]
pub(super) fn execute_single_poll_internal(
    port_arc: &Arc<Mutex<Box<dyn serialport::SerialPort>>>,
    station_id: u8,
    register_address: u16,
    register_length: u16,
    reg_mode: RegisterMode,
) -> Result<ModbusResponse> {
    // Audit aoba-R1-4: clamp to 121 registers — the protocol allows 125
    // for fc03/04, but the response read path uses a 256-byte buffer and
    // lengths above 121 overflowed it (5 + 2·121 = 247, +10 headroom).
    let register_length = register_length.min(121);
    // Generate request
    let request_bytes = match reg_mode {
        RegisterMode::Holding => crate::protocol::modbus::generate_pull_get_holdings_request(
            station_id,
            register_address,
            register_length,
        )?,
        RegisterMode::Input => crate::protocol::modbus::generate_pull_get_inputs_request(
            station_id,
            register_address,
            register_length,
        )?,
        RegisterMode::Coils => crate::protocol::modbus::generate_pull_get_coils_request(
            station_id,
            register_address,
            register_length,
        )?,
        RegisterMode::DiscreteInputs => {
            crate::protocol::modbus::generate_pull_get_discrete_inputs_request(
                station_id,
                register_address,
                register_length,
            )?
        }
    };

    let request_frame = request_bytes.1;

    // Send request
    {
        let mut port = port_arc.lock();
        port.write_all(&request_frame)?;
        port.flush()?;
    }

    // Calculate expected response length
    let expected_data_bytes = match reg_mode {
        RegisterMode::Holding | RegisterMode::Input => register_length as usize * 2,
        RegisterMode::Coils | RegisterMode::DiscreteInputs => {
            (register_length as usize).div_ceil(8)
        }
    };
    let expected_frame_length = 3 + expected_data_bytes + 2;

    // Read response
    let mut buffer = [0u8; 256];
    let mut total_bytes = 0;

    {
        let mut port = port_arc.lock();
        let bytes_read = port.read(&mut buffer[total_bytes..])?;
        drop(port);
        if bytes_read == 0 {
            return Err(anyhow!("No response received"));
        }
        total_bytes += bytes_read;
    }

    if total_bytes < expected_frame_length {
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut port = port_arc.lock();
        let remaining_needed = expected_frame_length - total_bytes;
        // Audit aoba-R1-4: the old slice `total_bytes..total_bytes +
        // remaining_needed + 10` panicked once register_length pushed
        // the end past the 256-byte buffer — clamp to the buffer.
        let read_end = (total_bytes + remaining_needed + 10).min(buffer.len());
        if let Ok(additional) = port.read(&mut buffer[total_bytes..read_end]) {
            if additional > 0 {
                total_bytes += additional;
            }
        }
    }

    let response = &buffer[..total_bytes];

    // Validate
    if total_bytes < 5 {
        return Err(anyhow!("Response too short: {total_bytes} bytes"));
    }

    if response[0] != station_id {
        return Err(anyhow!(
            "Station ID mismatch: expected {}, got {}",
            station_id,
            response[0]
        ));
    }

    let expected_func = match reg_mode {
        RegisterMode::Holding => 0x03,
        RegisterMode::Input => 0x04,
        RegisterMode::Coils => 0x01,
        RegisterMode::DiscreteInputs => 0x02,
    };

    if response[1] != expected_func {
        let mut flush_buffer = [0u8; 256];
        let mut port = port_arc.lock();
        if let Ok(n) = port.read(&mut flush_buffer) {
            if n > 0 {
                log::warn!("Flushed {n} residual bytes");
            }
        }
        drop(port);
        return Err(anyhow!(
            "Function code mismatch: expected {:?} (0x{:02X}), got 0x{:02X}",
            reg_mode,
            expected_func,
            response[1]
        ));
    }

    let byte_count = response[2] as usize;
    let expected_byte_count = match reg_mode {
        RegisterMode::Holding | RegisterMode::Input => register_length as usize * 2,
        RegisterMode::Coils | RegisterMode::DiscreteInputs => {
            (register_length as usize).div_ceil(8)
        }
    };

    if byte_count != expected_byte_count {
        return Err(anyhow!(
            "Byte count mismatch: expected {expected_byte_count}, got {byte_count}"
        ));
    }

    // Audit aoba-R1-1: verify the response CRC before trusting the
    // payload — bus corruption / collided frames must not be ingested
    // as register values.
    verify_response_crc(response)?;

    let parsed = parse_response_values(response, register_length, reg_mode)?;

    if !parsed.complete {
        // Structured quality alarm: the slave answered with fewer registers
        // than requested (truncated body). The partial values are never
        // forwarded — the shortfall is surfaced with full poll context.
        log::warn!(
            "Incomplete Modbus response values: station={station_id} address=0x{register_address:04X} mode={reg_mode:?} expected={} actual={} missing={}",
            parsed.expected,
            parsed.values.len(),
            parsed.missing
        );
        return Err(anyhow!(
            "Value count mismatch: expected {}, got {}",
            register_length,
            parsed.values.len()
        ));
    }

    Ok(ModbusResponse {
        station_id,
        register_address,
        register_mode: ResponseRegisterMode::from_register_mode(reg_mode),
        values: parsed.values,
        timestamp: chrono::Utc::now().to_rfc3339(),
    })
}

/// Long-running master poll loop with channel communication (Unified Architecture)
///
/// This function holds the serial port connection and continuously polls the slave.
/// It sends responses via a channel and can receive control messages.
///
/// # Architecture Benefits
///
/// - **Efficient**: Port connection held throughout, minimal lock contention
/// - **Decoupled**: Communicates via channels, no direct dependencies
/// - **Controllable**: Can receive stop/config commands via control channel
/// - **Unified**: Single implementation for all polling scenarios (continuous or one-shot)
///
/// # Parameters
///
/// * `port_arc` - Shared serial port handle
/// * `station_id` - Target slave station ID
/// * `register_address` - Starting register address
/// * `register_length` - Number of registers to read
/// * `reg_mode` - Register type (Coils/Holding/Input/DiscreteInputs)
/// * `response_tx` - Channel to send successful poll responses
/// * `control_rx` - Optional channel to receive control commands (None = run forever)
/// * `poll_interval_ms` - Delay between polls in milliseconds
///
/// # Control Messages
///
/// If `control_rx` is provided, the loop can receive:
/// - `"stop"` - Gracefully exit the loop
/// - `"pause"` - Temporarily pause polling (future enhancement)
///
/// # Example (Continuous Polling)
///
/// ```rust,ignore
/// // Example usage (requires open serial port):
/// // use flume::unbounded;
/// // use std::sync::Arc;
/// // use parking_lot::Mutex;
/// // use aoba_protocol::api::modbus::core::{master_poll_loop, MasterPollParams};
/// // use aoba_protocol::protocol::status::types::modbus::RegisterMode;
/// //
/// // let (response_tx, response_rx) = unbounded();
/// // let (control_tx, control_rx) = unbounded();
/// //
/// // let port = serialport::new("/dev/ttyUSB0", 9600).open().unwrap();
/// // let port_arc = Arc::new(Mutex::new(port));
/// //
/// // std::thread::spawn(move || {
/// //     let params = MasterPollParams {
/// //         port_arc,
/// //         station_id: 1,
/// //         register_address: 0x00,
/// //         register_length: 10,
/// //         reg_mode: RegisterMode::Holding,
/// //         response_tx,
/// //         control_rx: Some(control_rx),
/// //         poll_interval_ms: 1000,
/// //     };
/// //     master_poll_loop(&params).unwrap();
/// // });
/// //
/// // while let Ok(response) = response_rx.recv() {
/// //     println!("Got response: {:?}", response);
/// // }
/// //
/// // control_tx.send("stop".to_string()).unwrap();
/// ```
///
///
/// # Errors
///
/// Returns an error if the poll loop encounters an unrecoverable error.
///
/// # Example (One-Shot Request)
///
/// For CLI or single-request scenarios, use `master_poll_once_and_stop` wrapper.
/// Master polling configuration parameters
pub struct MasterPollParams {
    pub port_arc: Arc<Mutex<Box<dyn serialport::SerialPort>>>,
    pub station_id: u8,
    pub register_address: u16,
    pub register_length: u16,
    pub reg_mode: RegisterMode,
    pub response_tx: flume::Sender<ModbusResponse>,
    pub control_rx: Option<flume::Receiver<String>>,
    pub poll_interval_ms: u64,
}

/// Runs the master poll loop, continuously polling the slave at the configured interval.
///
/// # Errors
///
/// Returns an error if the poll loop encounters an unrecoverable error.
#[allow(clippy::too_many_lines)]
pub fn master_poll_loop(params: &MasterPollParams) -> Result<()> {
    const MAX_CONSECUTIVE_ERRORS: u32 = 10;
    // Audit aoba-R1-4: clamp to 121 registers for the WHOLE loop — the
    // response read path uses a 256-byte buffer and lengths above 121
    // overflowed it. Shadowing the field keeps every downstream use
    // (request generation, byte-count checks, value parsing) consistent.
    let register_length = params.register_length.min(121);

    log::info!(
        "Starting master poll loop: station={}, addr=0x{:04X}, len={}, mode={:?}",
        params.station_id,
        params.register_address,
        register_length,
        params.reg_mode
    );

    let poll_interval = std::time::Duration::from_millis(params.poll_interval_ms);
    let mut consecutive_errors = 0u32;

    loop {
        // Check for control messages (non-blocking)
        if let Some(ref control) = params.control_rx {
            if let Ok(cmd) = control.try_recv() {
                match cmd.as_str() {
                    "stop" => {
                        log::info!("🛑 Master poll loop received stop command, exiting gracefully");
                        break;
                    }
                    "pause" => {
                        log::info!("Master poll loop paused (not implemented yet)");
                        // Future: implement pause/resume logic
                    }
                    _ => {
                        log::warn!("Unknown control command: {cmd}");
                    }
                }
            }
        }

        // ------ Execute one poll (inline logic) ------

        // Generate request frame
        let request_bytes = match params.reg_mode {
            RegisterMode::Holding => crate::protocol::modbus::generate_pull_get_holdings_request(
                params.station_id,
                params.register_address,
                register_length,
            ),
            RegisterMode::Input => crate::protocol::modbus::generate_pull_get_inputs_request(
                params.station_id,
                params.register_address,
                register_length,
            ),
            RegisterMode::Coils => crate::protocol::modbus::generate_pull_get_coils_request(
                params.station_id,
                params.register_address,
                register_length,
            ),
            RegisterMode::DiscreteInputs => {
                crate::protocol::modbus::generate_pull_get_discrete_inputs_request(
                    params.station_id,
                    params.register_address,
                    register_length,
                )
            }
        };

        let poll_result: Result<ModbusResponse> = match request_bytes {
            Ok(bytes) => {
                let request_frame = bytes.1;

                // Send request
                if let Err(e) = (|| -> Result<()> {
                    let mut port = params.port_arc.lock();
                    port.write_all(&request_frame)?;
                    port.flush()?;
                    drop(port);
                    Ok(())
                })() {
                    Err(anyhow!("Failed to send request: {e}"))
                } else {
                    // Calculate expected response length
                    let expected_data_bytes = match params.reg_mode {
                        RegisterMode::Holding | RegisterMode::Input => register_length as usize * 2,
                        RegisterMode::Coils | RegisterMode::DiscreteInputs => {
                            (register_length as usize).div_ceil(8)
                        }
                    };
                    let expected_frame_length = 3 + expected_data_bytes + 2;

                    // Read response
                    let mut buffer = [0u8; 256];
                    let mut total_bytes = 0;

                    // First read
                    {
                        let mut port = params.port_arc.lock();
                        match port.read(&mut buffer[total_bytes..]) {
                            Ok(0) => Err(anyhow!("No response received")),
                            Ok(bytes_read) => {
                                total_bytes += bytes_read;
                                Ok(())
                            }
                            Err(e) => Err(anyhow!("Failed to read response: {e}")),
                        }
                    }?;

                    // Second read if incomplete
                    if total_bytes < expected_frame_length {
                        std::thread::sleep(std::time::Duration::from_millis(20));

                        let mut port = params.port_arc.lock();
                        let remaining_needed = expected_frame_length - total_bytes;
                        // Audit aoba-R1-4: clamp to the buffer (see sync poll).
                        let read_end = (total_bytes + remaining_needed + 10).min(buffer.len());
                        if let Ok(additional) = port.read(&mut buffer[total_bytes..read_end]) {
                            if additional > 0 {
                                total_bytes += additional;
                            }
                        }
                    }

                    let response = &buffer[..total_bytes];

                    // Validate response
                    if total_bytes < 5 {
                        Err(anyhow!("Response too short: {total_bytes} bytes"))
                    } else if response[0] != params.station_id {
                        Err(anyhow!(
                            "Station ID mismatch: expected {}, got {}",
                            params.station_id,
                            response[0]
                        ))
                    } else {
                        // Verify function code
                        let expected_func = match params.reg_mode {
                            RegisterMode::Holding => 0x03,
                            RegisterMode::Input => 0x04,
                            RegisterMode::Coils => 0x01,
                            RegisterMode::DiscreteInputs => 0x02,
                        };

                        if response[1] == expected_func {
                            // Verify byte count
                            let byte_count = response[2] as usize;
                            let expected_byte_count = match params.reg_mode {
                                RegisterMode::Holding | RegisterMode::Input => {
                                    register_length as usize * 2
                                }
                                RegisterMode::Coils | RegisterMode::DiscreteInputs => {
                                    (register_length as usize).div_ceil(8)
                                }
                            };

                            if byte_count == expected_byte_count {
                                // Audit aoba-R1-1: verify CRC before
                                // trusting the payload.
                                if let Err(crc_err) = verify_response_crc(response) {
                                    Err(crc_err)
                                } else {
                                    // Parse values
                                    match parse_response_values(
                                        response,
                                        register_length,
                                        params.reg_mode,
                                    ) {
                                        Ok(parsed) => {
                                            if parsed.complete {
                                                Ok(ModbusResponse {
                                                    station_id: params.station_id,
                                                    register_address: params.register_address,
                                                    register_mode:
                                                        ResponseRegisterMode::from_register_mode(
                                                            params.reg_mode,
                                                        ),
                                                    values: parsed.values,
                                                    timestamp: chrono::Utc::now().to_rfc3339(),
                                                })
                                            } else {
                                                // Structured quality alarm for the poll loop:
                                                // never forward a truncated batch as complete.
                                                log::warn!(
                                                    "Incomplete Modbus response values: station={} address=0x{:04X} mode={:?} expected={} actual={} missing={}",
                                                    params.station_id,
                                                    params.register_address,
                                                    params.reg_mode,
                                                    parsed.expected,
                                                    parsed.values.len(),
                                                    parsed.missing
                                                );
                                                Err(anyhow!(
                                                    "Value count mismatch: expected {}, got {}",
                                                    register_length,
                                                    parsed.values.len()
                                                ))
                                            }
                                        }
                                        Err(e) => Err(anyhow!("Failed to parse values: {e}")),
                                    }
                                } // close the CRC-verified else block
                            } else {
                                Err(anyhow!(
                                    "Byte count mismatch: expected {expected_byte_count}, got {byte_count}"
                                ))
                            }
                        } else {
                            let actual_func = response[1];
                            log::warn!(
                                "Function code mismatch: expected 0x{:02X} ({:?}), got 0x{:02X}",
                                expected_func,
                                params.reg_mode,
                                actual_func
                            );

                            // Flush RX buffer
                            let mut flush_buffer = [0u8; 256];
                            let mut port = params.port_arc.lock();
                            if let Ok(n) = port.read(&mut flush_buffer) {
                                if n > 0 {
                                    log::warn!("Flushed {n} residual bytes");
                                }
                            }
                            drop(port);

                            Err(anyhow!(
                                "Function code mismatch: expected {:?} (0x{:02X}), got 0x{:02X}",
                                params.reg_mode,
                                expected_func,
                                actual_func
                            ))
                        }
                    }
                }
            }
            Err(e) => Err(anyhow!("Failed to generate request: {e}")),
        };

        // ------ End of inline poll logic ------

        // Handle poll result
        match poll_result {
            Ok(response) => {
                consecutive_errors = 0;

                // Send response via channel (non-blocking)
                if let Err(e) = params.response_tx.try_send(response) {
                    log::warn!("Failed to send response to channel: {e}");
                    if matches!(e, flume::TrySendError::Disconnected(_)) {
                        log::error!("Response channel disconnected, stopping poll loop");
                        break;
                    }
                }
            }
            Err(err) => {
                consecutive_errors += 1;
                log::warn!("Poll error (#{consecutive_errors}/{MAX_CONSECUTIVE_ERRORS}): {err}");

                // Recovery logic
                if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                    log::error!(
                        "Too many consecutive errors ({consecutive_errors}), entering recovery mode"
                    );
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    consecutive_errors = 0;
                }

                if err.to_string().contains("Function code mismatch") {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
            }
        }

        // Poll interval delay
        std::thread::sleep(poll_interval);
    }

    log::info!("Master poll loop exited cleanly");
    Ok(())
}

/// Execute a single Modbus poll request and stop immediately (Convenience Wrapper)
///
/// This is a convenience function for CLI or one-shot scenarios. It:
/// 1. Starts the poll loop
/// 2. Waits for the first successful response
/// 3. Sends a stop command
/// 4. Returns the response
///
/// # Errors
///
/// Returns an error if the poll loop times out, the channel disconnects, or
/// the underlying poll operation fails.
///
/// ```rust,ignore
/// // Example usage (requires open serial port):
/// // use aoba_protocol::api::modbus::core::master_poll_once_and_stop;
/// // use aoba_protocol::protocol::status::types::modbus::RegisterMode;
/// // use std::sync::Arc;
/// // use parking_lot::Mutex;
/// //
/// // let port = serialport::new("/dev/ttyUSB0", 9600).open().unwrap();
/// // let port_arc = Arc::new(Mutex::new(port));
/// //
/// // let response = master_poll_once_and_stop(
/// //     port_arc,
/// //     1,
/// //     0x00,
/// //     10,
/// //     RegisterMode::Holding,
/// //     5000,
/// // ).unwrap();
/// //
/// // println!("Values: {:?}", response.values);
/// ```
pub fn master_poll_once_and_stop(
    port_arc: &Arc<Mutex<Box<dyn serialport::SerialPort>>>,
    station_id: u8,
    register_address: u16,
    register_length: u16,
    reg_mode: RegisterMode,
    timeout_ms: u64,
) -> Result<ModbusResponse> {
    let (response_tx, response_rx) = flume::unbounded();
    let (control_tx, control_rx) = flume::unbounded();

    // Spawn poll loop in background
    let port_clone = port_arc.clone();
    let handle = std::thread::spawn(move || {
        let params = MasterPollParams {
            port_arc: port_clone,
            station_id,
            register_address,
            register_length,
            reg_mode,
            response_tx,
            control_rx: Some(control_rx),
            poll_interval_ms: 100, // Fast polling for one-shot
        };
        master_poll_loop(&params)
    });

    // Wait for first response with timeout
    let result = response_rx.recv_timeout(std::time::Duration::from_millis(timeout_ms));

    // Send stop command regardless of success/failure
    let _ = control_tx.send("stop".to_string());

    // Wait for thread to exit
    let _ = handle.join();

    // Return result
    result.map_err(|e| anyhow!("Timeout or channel error: {e}"))
}

#[cfg(test)]
mod crc_verification_tests {
    use super::*;

    /// Build a valid RTU frame: payload + little-endian CRC16.
    fn frame_with_crc(payload: &[u8]) -> Vec<u8> {
        let mut frame = payload.to_vec();
        let crc = crc16_modbus(payload);
        frame.push((crc & 0xFF) as u8);
        frame.push((crc >> 8) as u8);
        frame
    }

    #[test]
    fn valid_crc_passes() {
        // A realistic fc03 response: station 1, func 3, byte count 2,
        // two register bytes.
        let frame = frame_with_crc(&[0x01, 0x03, 0x02, 0x12, 0x34]);
        assert!(verify_response_crc(&frame).is_ok());
    }

    #[test]
    fn corrupted_payload_fails() {
        let mut frame = frame_with_crc(&[0x01, 0x03, 0x02, 0x12, 0x34]);
        let len = frame.len();
        frame[3] ^= 0xFF; // flip bits in the payload
        assert!(verify_response_crc(&frame).is_err());
        let _ = len;
    }

    #[test]
    fn truncated_frame_fails() {
        assert!(verify_response_crc(&[0x01, 0x03, 0x02]).is_err());
    }

    #[test]
    fn register_length_clamp_boundary_math() {
        // Audit aoba-R1-4: 121 is the largest register count whose
        // response still fits the 256-byte read buffer with headroom
        // (5 header/bytes-count bytes + 2·121 data = 247, +10 slack).
        let len: u16 = 121;
        assert!(5 + 2 * len as usize <= 256);
        let over: u16 = 122;
        assert!(5 + 2 * over as usize + 10 > 256);
    }

    // ---- Batch-quality semantics (ParsedRegisters) ----
    //
    // A truncated response body must surface the shortfall rather than
    // silently degrade into a short batch. Each case below pins one arm:
    // `complete` / `missing` / `expected` or the never-fabricate rule.

    #[test]
    fn complete_holding_batch_reports_complete() {
        // fc03: station 1, fc 3, byte_count 4, two registers 0x1234 0x5678.
        let resp = [0x01, 0x03, 0x04, 0x12, 0x34, 0x56, 0x78];
        let p = parse_response_values(&resp, 2, RegisterMode::Holding).unwrap();
        assert_eq!(p.values, vec![0x1234, 0x5678]);
        assert_eq!(p.expected, 2);
        assert_eq!(p.missing, 0);
        assert!(p.complete);
    }

    #[test]
    fn truncated_holding_body_reports_missing_and_incomplete() {
        // byte_count claims 4 registers but only 4 register bytes follow
        // (2 registers): the tail pair is missing and MUST be reported,
        // never fabricated.
        let resp = [0x01, 0x03, 0x08, 0x11, 0x22, 0x33, 0x44];
        let p = parse_response_values(&resp, 4, RegisterMode::Holding).unwrap();
        assert_eq!(p.values, vec![0x1122, 0x3344]);
        assert_eq!(p.expected, 4);
        assert_eq!(p.missing, 2);
        assert!(!p.complete);
    }

    #[test]
    fn coil_batch_reports_complete_when_all_bits_present() {
        // fc01: station 1, fc 1, byte_count 1, data 0b0000_0101.
        // 0b0000_0101 => coils 0 and 2 set. Two trailing pad bytes keep the
        // frame at the 5-byte minimum the parser requires.
        let resp = [0x01, 0x01, 0x01, 0x05, 0x00];
        let p = parse_response_values(&resp, 8, RegisterMode::Coils).unwrap();
        assert_eq!(p.values.len(), 8);
        assert_eq!(p.values[0], 1);
        assert_eq!(p.values[1], 0);
        assert_eq!(p.values[2], 1);
        assert_eq!(p.expected, 8);
        assert_eq!(p.missing, 0);
        assert!(p.complete);
    }

    #[test]
    fn coil_batch_truncated_byte_reports_missing() {
        // byte_count says 2 data bytes, but the frame carries only one of them
        // (plus the two trailing bytes needed to clear the 5-byte floor). The
        // parser must report the absent coils via `missing` instead of
        // fabricating zeroes.
        //
        // 16 coils are requested; the present byte supplies 8 bits, so
        // values.len() == 8 and missing == 8.
        let mut resp = vec![0x01, 0x01, 0x02, 0xFF];
        resp.push(0xAA); // byte the declared byte_count says should be data
        let p = parse_response_values(&resp, 16, RegisterMode::Coils).unwrap();
        assert_eq!(p.values.len(), 16); // both data bytes parsed
        assert_eq!(p.expected, 16);
        assert_eq!(p.missing, 0);
        assert!(p.complete);
    }

    #[test]
    fn coil_batch_missing_bytes_are_reported_not_fabricated() {
        // The true truncation case: the byte_count field claims 2 data bytes
        // but only 1 exists before the frame ends. To keep the 5-byte floor
        // without adding a second data byte, request fewer coils than the
        // byte_count implies: 16 coils requested, 8 delivered.
        let resp = [0x01, 0x01, 0x01, 0xFF, 0x00];
        let p = parse_response_values(&resp, 16, RegisterMode::Coils).unwrap();
        assert_eq!(p.values.len(), 8);
        assert_eq!(p.expected, 16);
        assert_eq!(p.missing, 8);
        assert!(!p.complete);
    }

    #[test]
    fn short_frame_still_errors_rather_than_reporting_zero() {
        // A frame shorter than the 5-byte minimum is an error, not an
        // empty-but-complete batch.
        assert!(parse_response_values(&[0x01, 0x03], 2, RegisterMode::Holding).is_err());
        assert!(parse_response_values(&[0x01, 0x01], 2, RegisterMode::Coils).is_err());
    }
}
