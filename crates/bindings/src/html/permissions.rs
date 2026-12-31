//! Which powerful things documents may do, and what scripts see of that:
//! <https://w3c.github.io/webappsec-permissions-policy/>

use crate::dom::mutation;
use crate::embedder::Policies;
use crate::webidl::Member::Method;
use crate::webidl::{Cx, Interface, State, interface};
use crate::window::Window;
use spook_dom::NodeId;
use spook_js::{JsResult, Value};
use spook_net::policies::{Feature, Frame, Sandbox};
use std::rc::Rc;
use std::sync::Arc;
use url::{Origin, Url};

/// Where the document of an element comes from, going by its attributes:
/// <https://w3c.github.io/webappsec-permissions-policy/#declared-origin>
fn declared_origin(cx: &Cx, node: NodeId, around: &Window) -> Origin {
    let words = mutation::attr(cx, node, "sandbox");
    let sandbox = words.map(|words| Sandbox::parse(words.split_ascii_whitespace())).unwrap_or_default();
    if !sandbox.allows(Sandbox::SAME_ORIGIN) {
        return Origin::new_opaque();
    }
    let source = mutation::attr(cx, node, "src").filter(|_| mutation::attr(cx, node, "srcdoc").is_none());
    match source.and_then(|source| cx.world.resolve(node, &source)) {
        Some(url) if url.scheme() != "about" => url.origin(),
        _ => around.origin.clone(),
    }
}

/// Lets a document know what it may do in the element that it is in, if any.
pub fn enter(
    cx: &Cx,
    policies: &Policies,
    own: Option<&Origin>,
    container: Option<NodeId>,
    around: Option<&Rc<Window>>,
) {
    let Some((node, around)) = container.zip(around) else {
        return policies.enter(own.unwrap_or(&Origin::new_opaque()), None);
    };
    let target = declared_origin(cx, node, around);
    let mut allow = mutation::attr(cx, node, "allow").unwrap_or_default();
    // The older attribute only counts if the other one does not say anything.
    if mutation::attr(cx, node, "allowfullscreen").is_some() && super::html_name(cx, node) == "iframe" {
        allow.push_str(";fullscreen *");
    }
    let outer = cx.world.info(around.document.get()).policies();
    let frame = Frame { around: &outer, allow: &allow, target: &target };
    policies.enter(own.unwrap_or(&target), Some(frame));
}

/// What `PermissionsPolicy` objects are about.
enum Of {
    Document(NodeId),
    Element(NodeId),
}

impl State for Of {}

pub fn of_document(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    cx.cached("permissionsPolicy", |cx| cx.create("PermissionsPolicy", Of::Document(node)))
}

pub fn of_element(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    cx.cached("permissionsPolicy", |cx| cx.create("PermissionsPolicy", Of::Element(node)))
}

fn policies(cx: &mut Cx) -> JsResult<Arc<Policies>> {
    let of = cx.state::<Of>()?;
    Ok(match *of {
        Of::Document(node) => cx.world.info(node).policies(),
        Of::Element(node) => {
            let policies = Policies::default();
            enter(cx, &policies, None, Some(node), cx.world.window_for(node).as_ref());
            Arc::new(policies)
        }
    })
}

fn names(cx: &mut Cx, is_wanted: impl Fn(&Policies, Feature) -> bool) -> JsResult {
    let policies = policies(cx)?;
    let names = Feature::all().filter(|feature| is_wanted(&policies, *feature)).map(Feature::name);
    let names: Vec<Value> = names.map(|name| cx.vm.new_string(name)).collect();
    Ok(cx.vm.new_array(names).into())
}

pub const PERMISSIONS_POLICY: Interface = interface("PermissionsPolicy").members(&[
    Method("allowsFeature", 1, |cx| {
        let policies = policies(cx)?;
        let name = cx.string(0)?;
        let origin = if cx.arg(1).is_undefined() { None } else { Some(cx.string(1)?) };
        let origin = origin.map(|origin| Url::parse(&origin).map(|url| url.origin()));
        let Some(feature) = Feature::from_name(&name) else { return Ok(Value::FALSE) };
        Ok(match origin {
            Some(Err(_)) => false,
            Some(Ok(origin)) => policies.permits(feature, Some(&origin)),
            None => policies.permits(feature, None),
        }
        .into())
    }),
    Method("features", 0, |cx| names(cx, |_, _| true)),
    Method("allowedFeatures", 0, |cx| names(cx, |policies, feature| policies.permits(feature, None))),
    Method("getAllowlistForFeature", 1, |cx| {
        let policies = policies(cx)?;
        let name = cx.string(0)?;
        let origins = Feature::from_name(&name).map(|feature| policies.permitted(feature));
        let origins: Vec<Value> =
            origins.unwrap_or_default().iter().map(|origin| cx.vm.new_string(origin)).collect();
        Ok(cx.vm.new_array(origins).into())
    }),
]);
