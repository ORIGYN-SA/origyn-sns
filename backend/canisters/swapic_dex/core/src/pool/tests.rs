use super::*;
use crate::math::MathError;
use crate::store::OverlayError;
use crate::types::IdKind;

#[test]
fn math_and_overlay_errors_keep_their_cause() {
    let math = MathError::MulDivOverflow;
    assert_eq!(PoolError::from(math), PoolError::Math(math));
    let overlay = OverlayError::IdsExhausted(IdKind::Position);
    assert_eq!(PoolError::from(overlay), PoolError::Overlay(overlay));
    let tick = TickError::LiquidityNetOverflow { tick: 60 };
    assert_eq!(PoolError::from(tick), PoolError::Tick(tick));
}
