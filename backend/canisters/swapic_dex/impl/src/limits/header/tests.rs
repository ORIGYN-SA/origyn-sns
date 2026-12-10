use candid::types::{Type, TypeInner};
use candid::utils::encode_args;
use candid::{encode_one, CandidType, Int, Nat, Principal};
use swapic_dex_api_canister::swap::SwapArgs;
use swapic_dex_api_canister::{
    Destination, ExactInputParams, PauseSwitch, PauseTarget, PoolKey, Source, SwapRoute,
};

use super::*;

/// The request an HTTP gateway sends: the DEX's own type and `certificate_version`.
#[derive(CandidType)]
struct GatewayRequest {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    certificate_version: Option<u16>,
}

fn gateway_request() -> GatewayRequest {
    GatewayRequest {
        method: "GET".to_string(),
        url: "/metrics".to_string(),
        headers: vec![("cookie".to_string(), "a=1".to_string())],
        body: Vec::new(),
        certificate_version: Some(2),
    }
}

/// A request with one more field.
#[derive(CandidType)]
struct WithField<T> {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    zz_extra: T,
}

fn with_field<T>(extra: T) -> WithField<T> {
    WithField {
        method: "GET".to_string(),
        url: "/".to_string(),
        headers: Vec::new(),
        body: Vec::new(),
        zz_extra: extra,
    }
}

/// Whether `ty` names `nat` or `int`, from candid's own type: the expected answer.
fn names_number(ty: &Type, seen: &mut Vec<Type>) -> bool {
    if seen.contains(ty) {
        return false;
    }
    seen.push(ty.clone());
    match ty.as_ref() {
        TypeInner::Nat | TypeInner::Int => true,
        TypeInner::Opt(inner) | TypeInner::Vec(inner) => names_number(inner, seen),
        TypeInner::Record(fields) | TypeInner::Variant(fields) => {
            fields.iter().any(|field| names_number(&field.ty, seen))
        }
        TypeInner::Knot(id) => {
            candid::types::internal::find_type(id).is_some_and(|ty| names_number(&ty, seen))
        }
        _ => false,
    }
}

fn expected<T: CandidType>() -> bool {
    names_number(&T::ty(), &mut Vec::new())
}

/// A message with a type table of `entries` and arguments of the types `args`.
fn message(entries: &[&[u8]], args: &[&[u8]]) -> Vec<u8> {
    let mut bytes = b"DIDL".to_vec();
    bytes.push(u8::try_from(entries.len()).unwrap());
    for entry in entries {
        bytes.extend_from_slice(entry);
    }
    bytes.push(u8::try_from(args.len()).unwrap());
    for arg in args {
        bytes.extend_from_slice(arg);
    }
    bytes
}

#[test]
fn a_gateway_request_names_no_nat() {
    let request = encode_one(gateway_request()).unwrap();
    assert_eq!(names_nat_or_int(&request), Ok(false));
    let own = types::HttpRequest {
        method: "GET".to_string(),
        url: "/".to_string(),
        headers: Vec::new(),
        body: Vec::new().into(),
    };
    assert_eq!(names_nat_or_int(&encode_one(own).unwrap()), Ok(false));
}

#[test]
fn a_nat_or_an_int_anywhere_is_found() {
    let cases = [
        encode_one(with_field(Nat::from(1u8))).unwrap(),
        encode_one(with_field(Int::from(-1))).unwrap(),
        encode_one(with_field(Some(vec![Nat::from(1u8)]))).unwrap(),
        encode_one(with_field(vec![(1u8, Some(Int::from(1)))])).unwrap(),
        encode_args((gateway_request(), Nat::from(0u8))).unwrap(),
        encode_args((gateway_request(), 1u8, Int::from(0))).unwrap(),
        // A u128 is a nat on the wire.
        encode_args((gateway_request(), 1u128)).unwrap(),
        // A type no value uses counts too.
        encode_one(with_field(None::<Nat>)).unwrap(),
        encode_one(with_field(Vec::<Int>::new())).unwrap(),
    ];
    for bytes in cases {
        assert_eq!(names_nat_or_int(&bytes), Ok(true), "{bytes:02x?}");
    }
    // The sized numbers are no nat or int.
    let sized = encode_one(with_field((1u8, 2u16, 3u32, 4u64, -1i8, -2i64))).unwrap();
    assert_eq!(names_nat_or_int(&sized), Ok(false));
}

#[test]
fn the_answer_matches_candids_own_types() {
    let swap = SwapArgs {
        route: SwapRoute::ExactInput(ExactInputParams {
            token_in: Principal::anonymous(),
            path: Vec::new(),
            amount_in: Nat::from(1u8),
            amount_out_minimum: Nat::from(1u8),
        }),
        from: Source::DexBalance { subaccount: None },
        to: Destination::DexBalance { account: None },
        deadline: None,
    };
    let pool = PoolKey {
        token0: Principal::anonymous(),
        token1: Principal::anonymous(),
        fee: 3_000,
    };
    let pause = vec![
        PauseTarget::Switch(PauseSwitch::Swaps),
        PauseTarget::Token(Principal::anonymous()),
    ];
    let cases = [
        (encode_one(&swap).unwrap(), expected::<SwapArgs>()),
        (encode_one(&pool).unwrap(), expected::<PoolKey>()),
        (encode_one(&pause).unwrap(), expected::<Vec<PauseTarget>>()),
        (
            encode_one(gateway_request()).unwrap(),
            expected::<GatewayRequest>(),
        ),
    ];
    for (bytes, expected) in cases {
        assert_eq!(names_nat_or_int(&bytes), Ok(expected), "{bytes:02x?}");
    }
    assert!(expected::<SwapArgs>());
    assert!(!expected::<Vec<PauseTarget>>());
}

#[test]
fn every_kind_of_table_entry_is_read() {
    // A nat and an int written in more bytes than they need, as candid also reads them.
    assert_eq!(names_nat_or_int(&message(&[], &[&[0xfd, 0x7f]])), Ok(true));
    assert_eq!(
        names_nat_or_int(&message(&[], &[&[0xfc, 0xff, 0x7f]])),
        Ok(true)
    );
    // A func taking a nat, one returning an int, and one with neither, annotated.
    let func_in: &[u8] = &[0x6a, 0x01, 0x7d, 0x00, 0x01, 0x01];
    let func_out: &[u8] = &[0x6a, 0x00, 0x01, 0x7c, 0x00];
    let func_plain: &[u8] = &[0x6a, 0x01, 0x71, 0x01, 0x7e, 0x01, 0x02];
    assert_eq!(names_nat_or_int(&message(&[func_in], &[&[0x00]])), Ok(true));
    assert_eq!(
        names_nat_or_int(&message(&[func_out], &[&[0x00]])),
        Ok(true)
    );
    assert_eq!(
        names_nat_or_int(&message(&[func_plain], &[&[0x00]])),
        Ok(false)
    );
    // A service with a method "m" of the func type 0.
    let service: &[u8] = &[0x69, 0x01, 0x01, b'm', 0x00];
    assert_eq!(
        names_nat_or_int(&message(&[func_plain, service], &[&[0x01]])),
        Ok(false)
    );
    // A service whose method's type is written as a nat's code.
    let service_nat: &[u8] = &[0x69, 0x01, 0x01, b'm', 0x7d];
    assert_eq!(
        names_nat_or_int(&message(&[service_nat], &[&[0x00]])),
        Ok(true)
    );
    // A future type: its opcode, then a length and opaque bytes that may look like a nat.
    let future: &[u8] = &[0x67, 0x02, 0x7d, 0x7c];
    assert_eq!(names_nat_or_int(&message(&[future], &[&[0x71]])), Ok(false));
    assert_eq!(names_nat_or_int(&message(&[future], &[&[0x7d]])), Ok(true));
    // A record whose field id is written like a nat's code: only the field's type counts.
    let record: &[u8] = &[0x6c, 0x01, 0x7d, 0x71];
    assert_eq!(names_nat_or_int(&message(&[record], &[&[0x00]])), Ok(false));
    let opt_nat: &[u8] = &[0x6e, 0x7d];
    assert_eq!(names_nat_or_int(&message(&[opt_nat], &[&[0x71]])), Ok(true));
}

#[test]
fn a_header_candid_cannot_read_is_unreadable() {
    // Every cut of a message whose type table names a nat: unreadable, or the nat is found
    // before the cut.
    let full = encode_one(with_field(Nat::from(1u8))).unwrap();
    for cut in 0..full.len() {
        let read = names_nat_or_int(&full[..cut]);
        assert!(read.is_err() || read == Ok(true), "{cut}: {read:?}");
    }
    // Two requests whose every field starts with a different byte share only their header.
    let plain = encode_one(gateway_request()).unwrap();
    let other = encode_one(GatewayRequest {
        method: "POST".to_string(),
        url: "//".to_string(),
        headers: Vec::new(),
        body: vec![1],
        certificate_version: None,
    })
    .unwrap();
    let header = plain.iter().zip(&other).take_while(|(a, b)| a == b).count();
    for cut in 0..header {
        assert_eq!(names_nat_or_int(&plain[..cut]), Err(Unreadable), "{cut}");
    }
    assert_eq!(names_nat_or_int(&plain[..header]), Ok(false));
    assert_eq!(names_nat_or_int(b"DIDM\x00\x00"), Err(Unreadable));
    // A principal's code is no table entry.
    assert_eq!(
        names_nat_or_int(&message(&[&[0x68]], &[&[0x00]])),
        Err(Unreadable)
    );
    // A count far past the message runs out of bytes.
    let mut huge = b"DIDL".to_vec();
    huge.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0x0f]);
    assert_eq!(names_nat_or_int(&huge), Err(Unreadable));
    // A LEB128 of eleven bytes is too long for candid.
    let mut long = b"DIDL".to_vec();
    long.extend_from_slice(&[0x80; 10]);
    long.push(0x00);
    assert_eq!(names_nat_or_int(&long), Err(Unreadable));
}
