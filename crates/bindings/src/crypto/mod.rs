//! Web Crypto: <https://w3c.github.io/webcrypto/>

mod key;
mod request;
mod subtle;
mod supports;

pub use key::{CRYPTO_KEY, CryptoKey};
pub use request::bytes;
pub use subtle::SUBTLE_CRYPTO;

use crate::webidl::Member::{Get, Method, Secure};
use crate::webidl::{Cx, Interface, interface};
use spook_js::{JsResult, Shape};

/// <https://www.rfc-editor.org/rfc/rfc9562#section-5.4>
pub fn random_uuid() -> Option<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).ok()?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Some([&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-"))
}

fn get_random_values(cx: &mut Cx) -> JsResult {
    let array = cx.arg(0);
    let is_integers = matches!(
        array.as_object().map(|o| cx.vm.shape(o)),
        Some(Shape::View(name, ..)) if name != "DataView" && !name.starts_with("Float")
    );
    let Some((memory, start, length)) = cx.vm.buffer_source_range(array).filter(|_| is_integers) else {
        return cx.throw("TypeMismatchError", "The argument is not an array of integers");
    };
    if length > 65536 {
        return cx.throw("QuotaExceededError", "That is too much at once");
    }
    let mut bytes = vec![0; length];
    if getrandom::fill(&mut bytes).is_err() {
        return cx.throw("OperationError", "The system has no random numbers");
    }
    memory.borrow_mut()[start..start + length].copy_from_slice(&bytes);
    Ok(array)
}

pub const CRYPTO: Interface = interface("Crypto").everywhere().members(&[
    Secure(&Get("subtle", |cx| cx.cached("subtle", |cx| cx.create("SubtleCrypto", ())))),
    Method("getRandomValues", 1, get_random_values),
    Secure(&Method("randomUUID", 0, |cx| match random_uuid() {
        Some(uuid) => cx.new_string(&uuid),
        None => cx.throw("OperationError", "The system has no random numbers"),
    })),
]);
