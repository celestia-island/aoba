//! Enumerations mirroring the `serialport` 4 shapes, plus the private
//! conversions into the `serial2` backend types.

use std::fmt;
use std::str::FromStr;

/// Number of bits per character.
///
/// Same variants and order as `serialport` 4: `Five`, `Six`, `Seven`, `Eight`.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum DataBits {
    /// 5 bits per character.
    Five,
    /// 6 bits per character.
    Six,
    /// 7 bits per character.
    Seven,
    /// 8 bits per character.
    Eight,
}

impl fmt::Display for DataBits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            DataBits::Five => write!(f, "Five"),
            DataBits::Six => write!(f, "Six"),
            DataBits::Seven => write!(f, "Seven"),
            DataBits::Eight => write!(f, "Eight"),
        }
    }
}

impl From<DataBits> for u8 {
    fn from(value: DataBits) -> Self {
        match value {
            DataBits::Five => 5,
            DataBits::Six => 6,
            DataBits::Seven => 7,
            DataBits::Eight => 8,
        }
    }
}

impl TryFrom<u8> for DataBits {
    type Error = ();

    fn try_from(value: u8) -> core::result::Result<Self, Self::Error> {
        match value {
            5 => Ok(Self::Five),
            6 => Ok(Self::Six),
            7 => Ok(Self::Seven),
            8 => Ok(Self::Eight),
            _ => Err(()),
        }
    }
}

/// Parity checking modes.
///
/// Same variants and order as `serialport` 4: `None`, `Odd`, `Even`.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Parity {
    /// No parity bit.
    None,
    /// Parity bit sets odd number of 1 bits.
    Odd,
    /// Parity bit sets even number of 1 bits.
    Even,
}

impl fmt::Display for Parity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Parity::None => write!(f, "None"),
            Parity::Odd => write!(f, "Odd"),
            Parity::Even => write!(f, "Even"),
        }
    }
}

/// Number of stop bits.
///
/// Stop bits are transmitted after every character. Same variants as
/// `serialport` 4: `One`, `Two`.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum StopBits {
    /// One stop bit.
    One,
    /// Two stop bits.
    Two,
}

impl fmt::Display for StopBits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            StopBits::One => write!(f, "One"),
            StopBits::Two => write!(f, "Two"),
        }
    }
}

impl From<StopBits> for u8 {
    fn from(value: StopBits) -> Self {
        match value {
            StopBits::One => 1,
            StopBits::Two => 2,
        }
    }
}

impl TryFrom<u8> for StopBits {
    type Error = ();

    fn try_from(value: u8) -> core::result::Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::One),
            2 => Ok(Self::Two),
            _ => Err(()),
        }
    }
}

/// Flow control modes.
///
/// Same variants and order as `serialport` 4: `None`, `Software`, `Hardware`.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum FlowControl {
    /// No flow control.
    None,
    /// Flow control using XON/XOFF bytes.
    Software,
    /// Flow control using RTS/CTS signals.
    Hardware,
}

impl fmt::Display for FlowControl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            FlowControl::None => write!(f, "None"),
            FlowControl::Software => write!(f, "Software"),
            FlowControl::Hardware => write!(f, "Hardware"),
        }
    }
}

impl FromStr for FlowControl {
    type Err = ();

    fn from_str(s: &str) -> core::result::Result<Self, Self::Err> {
        match s {
            "None" | "none" | "n" => Ok(FlowControl::None),
            "Software" | "software" | "SW" | "sw" | "s" => Ok(FlowControl::Software),
            "Hardware" | "hardware" | "HW" | "hw" | "h" => Ok(FlowControl::Hardware),
            _ => Err(()),
        }
    }
}

/// Specifies which buffer or buffers to purge when calling [`SerialPort::clear`].
///
/// [`SerialPort::clear`]: crate::SerialPort::clear
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ClearBuffer {
    /// Specify to clear data received but not read.
    Input,
    /// Specify to clear data written but not yet transmitted.
    Output,
    /// Specify to clear both data received and data not yet transmitted.
    All,
}

// ---- private conversions into the serial2 backend ----

pub(crate) fn char_size(data_bits: DataBits) -> serial2::CharSize {
    match data_bits {
        DataBits::Five => serial2::CharSize::Bits5,
        DataBits::Six => serial2::CharSize::Bits6,
        DataBits::Seven => serial2::CharSize::Bits7,
        DataBits::Eight => serial2::CharSize::Bits8,
    }
}

pub(crate) fn parity(parity: Parity) -> serial2::Parity {
    match parity {
        Parity::None => serial2::Parity::None,
        Parity::Odd => serial2::Parity::Odd,
        Parity::Even => serial2::Parity::Even,
    }
}

pub(crate) fn stop_bits(stop_bits: StopBits) -> serial2::StopBits {
    match stop_bits {
        StopBits::One => serial2::StopBits::One,
        StopBits::Two => serial2::StopBits::Two,
    }
}

pub(crate) fn flow_control(flow_control: FlowControl) -> serial2::FlowControl {
    match flow_control {
        FlowControl::None => serial2::FlowControl::None,
        FlowControl::Software => serial2::FlowControl::XonXoff,
        FlowControl::Hardware => serial2::FlowControl::RtsCts,
    }
}

pub(crate) fn data_bits_from(char_size: serial2::CharSize) -> DataBits {
    match char_size {
        serial2::CharSize::Bits5 => DataBits::Five,
        serial2::CharSize::Bits6 => DataBits::Six,
        serial2::CharSize::Bits7 => DataBits::Seven,
        serial2::CharSize::Bits8 => DataBits::Eight,
    }
}

pub(crate) fn parity_from(parity: serial2::Parity) -> Parity {
    match parity {
        serial2::Parity::None => Parity::None,
        serial2::Parity::Odd => Parity::Odd,
        serial2::Parity::Even => Parity::Even,
    }
}

pub(crate) fn stop_bits_from(stop_bits: serial2::StopBits) -> StopBits {
    match stop_bits {
        serial2::StopBits::One => StopBits::One,
        serial2::StopBits::Two => StopBits::Two,
    }
}

pub(crate) fn flow_control_from(flow_control: serial2::FlowControl) -> FlowControl {
    match flow_control {
        serial2::FlowControl::None => FlowControl::None,
        serial2::FlowControl::XonXoff => FlowControl::Software,
        serial2::FlowControl::RtsCts => FlowControl::Hardware,
    }
}

/// Apply the builder-level serial settings to a `serial2` [`Settings`] value.
pub(crate) fn apply_settings(
    settings: &mut serial2::Settings,
    builder: &crate::SerialPortBuilder,
) -> std::io::Result<()> {
    settings.set_raw();
    settings.set_baud_rate(builder.baud_rate)?;
    settings.set_char_size(char_size(builder.data_bits));
    settings.set_stop_bits(stop_bits(builder.stop_bits));
    settings.set_parity(parity(builder.parity));
    settings.set_flow_control(flow_control(builder.flow_control));
    Ok(())
}
