//! S7 data-type vocabulary.
//!
//! These are the field types an S7 data block can declare. The vocabulary
//! lives here so every consumer agrees on the names; the *decoding* of a field
//! out of a DB byte slice (bit extraction, scaling to physical units) stays in
//! the consuming service, because it is tied to that service's sensor and alarm
//! semantics.

/// S7 data type for a field within a DB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum S7DataType {
    /// Boolean (1 bit).
    Bool,
    /// Unsigned 8-bit integer.
    Byte,
    /// Unsigned 16-bit integer.
    Word,
    /// Unsigned 32-bit integer.
    Dword,
    /// Signed 16-bit integer.
    Int,
    /// Signed 32-bit integer.
    Dint,
    /// 32-bit IEEE 754 floating point.
    Real,
    /// Character string.
    String,
    /// S7 timer (S5TIME format).
    Timer,
    /// S7 counter (BCD format).
    Counter,
}

impl S7DataType {
    /// Wire size of one element in bytes (undefined for bit-addressed BOOL).
    #[must_use]
    pub const fn fixed_size_bytes(self) -> Option<usize> {
        match self {
            Self::Bool => None,
            Self::Byte => Some(1),
            Self::Word | Self::Int | Self::Timer | Self::Counter => Some(2),
            Self::Dword | Self::Dint | Self::Real => Some(4),
            Self::String => None,
        }
    }

    /// Whether this type is addressed at bit granularity.
    #[must_use]
    pub const fn is_bit_addressed(self) -> bool {
        matches!(self, Self::Bool)
    }
}

#[cfg(test)]
mod tests {
    use super::S7DataType;

    #[test]
    fn fixed_sizes_match_the_s7_wire_widths() {
        assert_eq!(S7DataType::Byte.fixed_size_bytes(), Some(1));
        assert_eq!(S7DataType::Word.fixed_size_bytes(), Some(2));
        assert_eq!(S7DataType::Int.fixed_size_bytes(), Some(2));
        assert_eq!(S7DataType::Timer.fixed_size_bytes(), Some(2));
        assert_eq!(S7DataType::Counter.fixed_size_bytes(), Some(2));
        assert_eq!(S7DataType::Dword.fixed_size_bytes(), Some(4));
        assert_eq!(S7DataType::Dint.fixed_size_bytes(), Some(4));
        assert_eq!(S7DataType::Real.fixed_size_bytes(), Some(4));
    }

    #[test]
    fn variable_width_types_report_no_fixed_size() {
        // BOOL is bit-addressed and STRING carries its own length prefix, so
        // neither has one fixed byte width.
        assert_eq!(S7DataType::Bool.fixed_size_bytes(), None);
        assert_eq!(S7DataType::String.fixed_size_bytes(), None);
    }

    #[test]
    fn bool_is_the_only_bit_addressed_type() {
        assert!(S7DataType::Bool.is_bit_addressed());
        for t in [
            S7DataType::Byte,
            S7DataType::Word,
            S7DataType::Dword,
            S7DataType::Int,
            S7DataType::Dint,
            S7DataType::Real,
            S7DataType::String,
            S7DataType::Timer,
            S7DataType::Counter,
        ] {
            assert!(!t.is_bit_addressed(), "{t:?} must not be bit-addressed");
        }
    }
}
