//! <https://html.spec.whatwg.org/multipage/sanitizer-api.html>

use crate::webidl::Member::Method;
use crate::webidl::{Cx, Interface, State, interface};
use spook_html::sanitizer::{Config, ElementRule, Name};
use spook_js::{JsResult, ObjectId, Value};
use std::cell::RefCell;

const HTML: Option<&str> = Some(spook_dom::Namespace::HTML);

struct Settings(RefCell<Config>);

impl State for Settings {}

pub const SANITIZER: Interface = interface("Sanitizer").constructor(0, construct).members(&[
    Method("get", 0, get),
    Method("allowElement", 1, allow_element),
    Method("removeElement", 1, |cx| {
        let name = read_name(cx, cx.arg(0), HTML)?;
        let state = cx.state::<Settings>()?;
        Ok(state.0.borrow_mut().remove_element(&name).into())
    }),
    Method("replaceElementWithChildren", 1, |cx| {
        let name = read_name(cx, cx.arg(0), HTML)?;
        let state = cx.state::<Settings>()?;
        Ok(state.0.borrow_mut().replace_element_with_children(&name).into())
    }),
    Method("allowProcessingInstruction", 1, |cx| {
        let target = read_pi(cx, cx.arg(0))?;
        let state = cx.state::<Settings>()?;
        Ok(state.0.borrow_mut().allow_processing_instruction(&target).into())
    }),
    Method("removeProcessingInstruction", 1, |cx| {
        let target = read_pi(cx, cx.arg(0))?;
        let state = cx.state::<Settings>()?;
        Ok(state.0.borrow_mut().remove_processing_instruction(&target).into())
    }),
    Method("allowAttribute", 1, |cx| {
        let name = read_name(cx, cx.arg(0), None)?;
        let state = cx.state::<Settings>()?;
        Ok(state.0.borrow_mut().allow_attribute(&name).into())
    }),
    Method("removeAttribute", 1, |cx| {
        let name = read_name(cx, cx.arg(0), None)?;
        let state = cx.state::<Settings>()?;
        Ok(state.0.borrow_mut().remove_attribute(&name).into())
    }),
    Method("setComments", 1, |cx| {
        let allow = cx.bool(0);
        let state = cx.state::<Settings>()?;
        Ok(state.0.borrow_mut().set_comments(allow).into())
    }),
    Method("setDataAttributes", 1, |cx| {
        let allow = cx.bool(0);
        let state = cx.state::<Settings>()?;
        Ok(state.0.borrow_mut().set_data_attributes(allow).into())
    }),
    Method("setJavascriptURLs", 1, |cx| {
        let allow = cx.bool(0);
        let state = cx.state::<Settings>()?;
        Ok(state.0.borrow_mut().set_javascript_urls(allow).into())
    }),
    Method("removeUnsafe", 0, |cx| {
        let state = cx.state::<Settings>()?;
        Ok(state.0.borrow_mut().remove_unsafe().into())
    }),
]);

fn construct(cx: &mut Cx) -> JsResult {
    let value = cx.arg(0);
    let config = if value.is_undefined() {
        Config::default_config()
    } else if matches!(value, Value::String(_)) {
        let preset = cx.text(value)?;
        if preset != "default" {
            return cx.type_error("There is no such sanitizer preset");
        }
        Config::default_config()
    } else {
        let dict = cx.to_dict(value)?;
        read_config(cx, dict, true)?
    };
    cx.construct(Settings(RefCell::new(config)))
}

fn get(cx: &mut Cx) -> JsResult {
    let config = cx.state::<Settings>()?.0.borrow().sorted();
    config_value(cx, &config)
}

fn allow_element(cx: &mut Cx) -> JsResult {
    let rule = read_element_rule(cx, cx.arg(0))?;
    let state = cx.state::<Settings>()?;
    Ok(state.0.borrow_mut().allow_element(rule).into())
}

/// A sanitizer for the options argument at `index`: `None` for the unsafe
/// methods when there is no sanitizer member.
pub fn for_options(cx: &mut Cx, index: usize, safe: bool) -> JsResult<Option<Config>> {
    let options = cx.dict(index)?;
    let Some(options) = options else {
        return Ok(if safe { Some(Config::default_config()) } else { None });
    };
    let Some(value) = cx.member(Some(options), "sanitizer")? else {
        return Ok(if safe { Some(Config::default_config()) } else { None });
    };
    let mut config = if matches!(value, Value::String(_)) {
        let preset = cx.text(value)?;
        if preset != "default" {
            return cx.type_error("There is no such sanitizer preset");
        }
        Config::default_config()
    } else if cx.is(value, "Sanitizer") {
        match cx.state_of::<Settings>(value) {
            Some(state) => state.0.borrow().clone(),
            None => return cx.type_error("The sanitizer is not one"),
        }
    } else {
        let dict = cx.to_dict(value)?;
        read_config(cx, dict, !safe)?
    };
    if safe {
        config.remove_unsafe();
    }
    Ok(Some(config))
}

// Reading a configuration from scripts.

fn read_config(cx: &mut Cx, dict: Option<ObjectId>, permissive: bool) -> JsResult<Config> {
    let elements = match cx.member(dict, "elements")? {
        Some(value) => Some(read_element_list(cx, value)?),
        None => None,
    };
    let remove_elements = match cx.member(dict, "removeElements")? {
        Some(value) => Some(read_name_list(cx, value, HTML)?),
        None => None,
    };
    let replace_with_children = match cx.member(dict, "replaceWithChildrenElements")? {
        Some(value) => Some(read_name_list(cx, value, HTML)?),
        None => None,
    };
    let processing_instructions = match cx.member(dict, "processingInstructions")? {
        Some(value) => Some(read_pi_list(cx, value)?),
        None => None,
    };
    let remove_processing_instructions = match cx.member(dict, "removeProcessingInstructions")? {
        Some(value) => Some(read_pi_list(cx, value)?),
        None => None,
    };
    let attributes = match cx.member(dict, "attributes")? {
        Some(value) => Some(read_name_list(cx, value, None)?),
        None => None,
    };
    let remove_attributes = match cx.member(dict, "removeAttributes")? {
        Some(value) => Some(read_name_list(cx, value, None)?),
        None => None,
    };
    let comments = match cx.member(dict, "comments")? {
        Some(value) => cx.vm.to_boolean(value),
        None => permissive,
    };
    let data_attributes = match cx.member(dict, "dataAttributes")? {
        Some(value) => Some(cx.vm.to_boolean(value)),
        None => None,
    };
    let javascript_urls = match cx.member(dict, "javascriptURLs")? {
        Some(value) => cx.vm.to_boolean(value),
        None => permissive,
    };
    let remove_elements =
        if elements.is_none() && remove_elements.is_none() { Some(Vec::new()) } else { remove_elements };
    let remove_attributes = if attributes.is_none() && remove_attributes.is_none() {
        Some(Vec::new())
    } else {
        remove_attributes
    };
    let (processing_instructions, remove_processing_instructions) =
        if processing_instructions.is_none() && remove_processing_instructions.is_none() {
            if permissive { (None, Some(Vec::new())) } else { (Some(Vec::new()), None) }
        } else {
            (processing_instructions, remove_processing_instructions)
        };
    let data_attributes =
        if attributes.is_some() && data_attributes.is_none() { Some(permissive) } else { data_attributes };
    let config = Config {
        elements,
        remove_elements,
        replace_with_children,
        processing_instructions,
        remove_processing_instructions,
        attributes,
        remove_attributes,
        comments,
        data_attributes,
        javascript_urls,
    };
    if !config.is_valid() {
        return cx.type_error("The sanitizer configuration is not valid");
    }
    Ok(config)
}

/// The items of a list. Reading one can run scripts, which may forget the others.
fn read_sequence(cx: &mut Cx, value: Value) -> JsResult<Vec<Value>> {
    let values = cx.vm.values_of(value)?;
    cx.hold(&values);
    Ok(values)
}

fn read_name_list(cx: &mut Cx, value: Value, default_namespace: Option<&str>) -> JsResult<Vec<Name>> {
    let values = read_sequence(cx, value)?;
    let mut names = Vec::with_capacity(values.len());
    for item in values {
        names.push(read_name(cx, item, default_namespace)?);
    }
    Ok(names)
}

fn read_name(cx: &mut Cx, value: Value, default_namespace: Option<&str>) -> JsResult<Name> {
    match value {
        Value::Object(_) => {
            let dict = cx.to_dict(value)?;
            let Some(name) = cx.member_string(dict, "name")? else {
                return cx.type_error("A sanitizer name needs a name");
            };
            let namespace = read_namespace(cx, dict, default_namespace)?;
            Ok(Name { name, namespace })
        }
        Value::Null | Value::Undefined => cx.type_error("This is not a sanitizer name"),
        _ => Ok(Name::new(cx.text(value)?, default_namespace)),
    }
}

fn read_namespace(cx: &mut Cx, dict: Option<ObjectId>, default: Option<&str>) -> JsResult<Option<String>> {
    match cx.member(dict, "namespace")? {
        None => Ok(default.map(str::to_owned)),
        Some(value) if value.is_nullish() => Ok(None),
        Some(value) => {
            let namespace = cx.text(value)?;
            Ok((!namespace.is_empty()).then_some(namespace))
        }
    }
}

fn read_element_rule(cx: &mut Cx, value: Value) -> JsResult<ElementRule> {
    match value {
        Value::Null | Value::Undefined => cx.type_error("This is not a sanitizer element"),
        Value::Object(_) => {
            let dict = cx.to_dict(value)?;
            let Some(name) = cx.member_string(dict, "name")? else {
                return cx.type_error("A sanitizer element needs a name");
            };
            let namespace = read_namespace(cx, dict, HTML)?;
            let mut attributes = None;
            if let Some(list) = cx.member(dict, "attributes")? {
                attributes = Some(read_name_list(cx, list, None)?);
            }
            let mut remove_attributes = None;
            if let Some(list) = cx.member(dict, "removeAttributes")? {
                remove_attributes = Some(read_name_list(cx, list, None)?);
            }
            if attributes.is_none() && remove_attributes.is_none() {
                remove_attributes = Some(Vec::new());
            }
            Ok(ElementRule { name: Name { name, namespace }, attributes, remove_attributes })
        }
        _ => Ok(ElementRule {
            name: Name::new(cx.text(value)?, HTML),
            attributes: None,
            remove_attributes: Some(Vec::new()),
        }),
    }
}

fn read_element_list(cx: &mut Cx, value: Value) -> JsResult<Vec<ElementRule>> {
    let values = read_sequence(cx, value)?;
    let mut rules = Vec::with_capacity(values.len());
    for item in values {
        rules.push(read_element_rule(cx, item)?);
    }
    Ok(rules)
}

fn read_pi(cx: &mut Cx, value: Value) -> JsResult<String> {
    match value {
        Value::Object(_) => {
            let dict = cx.to_dict(value)?;
            match cx.member_string(dict, "target")? {
                Some(target) => Ok(target),
                None => cx.type_error("A processing instruction needs a target"),
            }
        }
        Value::Null | Value::Undefined => cx.type_error("This is not a processing instruction target"),
        _ => cx.text(value),
    }
}

fn read_pi_list(cx: &mut Cx, value: Value) -> JsResult<Vec<String>> {
    let values = read_sequence(cx, value)?;
    let mut names = Vec::with_capacity(values.len());
    for item in values {
        names.push(read_pi(cx, item)?);
    }
    Ok(names)
}

// Giving a configuration to scripts.

fn boolean(value: bool) -> Value {
    if value { Value::TRUE } else { Value::FALSE }
}

fn namespace_value(cx: &mut Cx, namespace: Option<&str>) -> Value {
    match namespace {
        Some(namespace) => cx.vm.new_string(namespace),
        None => Value::Null,
    }
}

fn name_value(cx: &mut Cx, name: &Name) -> Value {
    let object = cx.vm.new_object();
    let text = cx.vm.new_string(&name.name);
    cx.put(object, "name", text);
    let namespace = namespace_value(cx, name.namespace.as_deref());
    cx.put(object, "namespace", namespace);
    object.into()
}

fn names_value(cx: &mut Cx, names: &[Name]) -> Value {
    let values: Vec<Value> = names.iter().map(|name| name_value(cx, name)).collect();
    cx.vm.new_array(values).into()
}

fn element_value(cx: &mut Cx, rule: &ElementRule) -> Value {
    let object = cx.vm.new_object();
    let text = cx.vm.new_string(&rule.name.name);
    cx.put(object, "name", text);
    let namespace = namespace_value(cx, rule.name.namespace.as_deref());
    cx.put(object, "namespace", namespace);
    if let Some(attributes) = &rule.attributes {
        let list = names_value(cx, attributes);
        cx.put(object, "attributes", list);
    }
    if let Some(attributes) = &rule.remove_attributes {
        let list = names_value(cx, attributes);
        cx.put(object, "removeAttributes", list);
    }
    object.into()
}

fn targets_value(cx: &mut Cx, targets: &[String]) -> Value {
    let values: Vec<Value> = targets
        .iter()
        .map(|target| {
            let object = cx.vm.new_object();
            let text = cx.vm.new_string(target);
            cx.put(object, "target", text);
            object.into()
        })
        .collect();
    cx.vm.new_array(values).into()
}

fn config_value(cx: &mut Cx, config: &Config) -> JsResult {
    let object = cx.vm.new_object();
    if let Some(elements) = &config.elements {
        let values: Vec<Value> = elements.iter().map(|rule| element_value(cx, rule)).collect();
        let array = cx.vm.new_array(values).into();
        cx.put(object, "elements", array);
    } else if let Some(elements) = &config.remove_elements {
        let values = names_value(cx, elements);
        cx.put(object, "removeElements", values);
    }
    if let Some(elements) = &config.replace_with_children {
        let values = names_value(cx, elements);
        cx.put(object, "replaceWithChildrenElements", values);
    }
    if let Some(list) = &config.processing_instructions {
        let values = targets_value(cx, list);
        cx.put(object, "processingInstructions", values);
    } else if let Some(list) = &config.remove_processing_instructions {
        let values = targets_value(cx, list);
        cx.put(object, "removeProcessingInstructions", values);
    }
    if let Some(attributes) = &config.attributes {
        let values = names_value(cx, attributes);
        cx.put(object, "attributes", values);
    } else if let Some(attributes) = &config.remove_attributes {
        let values = names_value(cx, attributes);
        cx.put(object, "removeAttributes", values);
    }
    cx.put(object, "comments", boolean(config.comments));
    if let Some(allow) = config.data_attributes {
        cx.put(object, "dataAttributes", boolean(allow));
    }
    cx.put(object, "javascriptURLs", boolean(config.javascript_urls));
    Ok(object.into())
}
