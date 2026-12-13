use anyhow::{Result, ensure};
use bytes::Bytes;
use sbe_schema::{WriteBuf, message_header_codec, trade_tick_codec};
use std::{
    fs::File,
    io::Read,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

use super::SYMBOL_LENGTH;

const OKX_PUBLIC_TRADES_PRODUCER_ID: u8 = 1;

fn process_source_epoch() -> Option<(u64, u64)> {
    static PROCESS_SOURCE_EPOCH: OnceLock<Option<(u64, u64)>> = OnceLock::new();
    PROCESS_SOURCE_EPOCH
        .get_or_init(|| {
            // Epoch is minted by FeedHandlers once per producer process. It is
            // serialized into every tick, so recorded/replayed envelopes keep
            // their original epoch rather than regenerating one on replay.
            let mut bytes = [0u8; 16];
            File::open("/dev/urandom")
                .ok()?
                .read_exact(&mut bytes)
                .ok()?;
            Some((
                u64::from_be_bytes(bytes[..8].try_into().ok()?),
                u64::from_be_bytes(bytes[8..].try_into().ok()?),
            ))
        })
        .as_ref()
        .copied()
}

fn next_source_record_sequence() -> Option<u64> {
    static SOURCE_RECORD_SEQUENCE: AtomicU64 = AtomicU64::new(1);
    SOURCE_RECORD_SEQUENCE
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            current.checked_add(1)
        })
        .ok()
}

pub(crate) fn encode_trade_tick(
    symbol: &str,
    trade_id: &str,
    timestamp: u64,
    price: f64,
    size: f64,
    side: &str,
) -> Result<Bytes> {
    ensure!(
        symbol.is_ascii() && symbol.len() <= SYMBOL_LENGTH,
        "instrument ID does not fit the SBE symbol field: {symbol}"
    );
    ensure!(
        trade_id.is_ascii() && trade_id.len() <= SYMBOL_LENGTH,
        "trade ID does not fit the SBE trade ID field"
    );
    ensure!(
        price.is_finite() && price > 0.0 && size.is_finite() && size > 0.0,
        "trade price and size must be positive finite values"
    );
    let side = match side {
        "buy" => 1,
        "sell" => 2,
        _ => anyhow::bail!("unsupported OKX trade side: {side}"),
    };

    let mut symbol_bytes = [b' '; SYMBOL_LENGTH];
    symbol_bytes[..symbol.len()].copy_from_slice(symbol.as_bytes());
    let mut trade_id_bytes = [b' '; SYMBOL_LENGTH];
    trade_id_bytes[..trade_id.len()].copy_from_slice(trade_id.as_bytes());
    let (source_epoch_high, source_epoch_low) = process_source_epoch()
        .ok_or_else(|| anyhow::anyhow!("could not initialize trade source epoch"))?;
    ensure!(
        source_epoch_high != 0 || source_epoch_low != 0,
        "trade source epoch must be nonzero"
    );
    let source_sequence = next_source_record_sequence()
        .ok_or_else(|| anyhow::anyhow!("trade source record sequence exhausted"))?;

    let header_length = message_header_codec::ENCODED_LENGTH;
    let mut buffer = vec![0; header_length + trade_tick_codec::SBE_BLOCK_LENGTH as usize];
    let mut encoder = trade_tick_codec::TradeTickEncoder::default()
        .wrap(WriteBuf::new(&mut buffer), header_length);
    encoder.symbol(symbol_bytes);
    encoder.trade_id(trade_id_bytes);
    encoder.timestamp(timestamp);
    encoder.price(price);
    encoder.size(size);
    encoder.side(side);
    encoder.producer_id(OKX_PUBLIC_TRADES_PRODUCER_ID);
    encoder.source_epoch_high(source_epoch_high);
    encoder.source_epoch_low(source_epoch_low);
    encoder.source_record_sequence(source_sequence);
    drop(encoder.header(0));
    Ok(Bytes::from(buffer))
}

#[cfg(test)]
mod tests {
    use super::{OKX_PUBLIC_TRADES_PRODUCER_ID, encode_trade_tick};

    #[test]
    fn encodes_trade_fields_and_buy_side() {
        let message = encode_trade_tick(
            "BTC-USDT",
            "trade-42",
            1_700_000_000_000,
            42_123.5,
            0.25,
            "buy",
        )
        .unwrap();

        assert_eq!(message.len(), 122);
        assert_eq!(u16::from_le_bytes([message[0], message[1]]), 114);
        assert_eq!(u16::from_le_bytes([message[2], message[3]]), 3);
        assert_eq!(u16::from_le_bytes([message[6], message[7]]), 10);
        assert_eq!(&message[8..16], b"BTC-USDT");
        assert_eq!(&message[40..48], b"trade-42");
        assert_eq!(
            u64::from_le_bytes(message[72..80].try_into().unwrap()),
            1_700_000_000_000
        );
        assert_eq!(
            f64::from_le_bytes(message[80..88].try_into().unwrap()),
            42_123.5
        );
        assert_eq!(
            f64::from_le_bytes(message[88..96].try_into().unwrap()),
            0.25
        );
        assert_eq!(message[96], 1);
        assert_eq!(message[97], OKX_PUBLIC_TRADES_PRODUCER_ID);
        let epoch_high = u64::from_le_bytes(message[98..106].try_into().unwrap());
        let epoch_low = u64::from_le_bytes(message[106..114].try_into().unwrap());
        assert_ne!((epoch_high, epoch_low), (0, 0));
        let sequence = u64::from_le_bytes(message[114..122].try_into().unwrap());
        assert_ne!(sequence, 0);
        let second = encode_trade_tick(
            "BTC-USDT",
            "trade-43",
            1_700_000_000_001,
            42_123.6,
            0.25,
            "buy",
        )
        .unwrap();
        assert_eq!(&message[98..114], &second[98..114]);
        assert!(u64::from_le_bytes(second[114..122].try_into().unwrap()) > sequence);
    }

    #[test]
    fn encodes_sell_side() {
        let message = encode_trade_tick("ETH-USDT", "7", 1, 2.0, 3.0, "sell").unwrap();

        assert_eq!(message[96], 2);
    }

    #[test]
    fn rejects_invalid_trade_inputs() {
        assert!(encode_trade_tick("é", "1", 1, 2.0, 3.0, "buy").is_err());
        assert!(encode_trade_tick("A", &"x".repeat(33), 1, 2.0, 3.0, "buy").is_err());
        assert!(encode_trade_tick("A", "1", 1, f64::NAN, 3.0, "buy").is_err());
        assert!(encode_trade_tick("A", "1", 1, 2.0, 0.0, "buy").is_err());
        assert!(encode_trade_tick("A", "1", 1, 2.0, 3.0, "unknown").is_err());
    }
}
