//! What expressions find. Runs no script.

use super::parse::{Axis, Expr, Function, Operator, Step, Test};
use spook_dom::{Attribute, Document, Namespace, NodeData, NodeId};
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

/// A node in the sense of XPath.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    /// Also an attribute without an element.
    Node(NodeId),
    /// An attribute of an element, by its index.
    Attribute(NodeId, usize),
}

/// Nodes are in tree order, without repetitions.
#[derive(Clone, Debug)]
pub enum Found {
    Nodes(Vec<Item>),
    Number(f64),
    Text(String),
    Truth(bool),
}

/// An expression asked for the nodes of something else.
#[derive(Debug)]
pub struct NotNodes;

type Result<T> = std::result::Result<T, NotNodes>;

pub struct Run<'a> {
    pub document: &'a Document,
    /// What the prefixes of the expression stand for. An empty text is no
    /// namespace.
    pub namespaces: &'a [String],
    /// The place of each node in the tree of the context node.
    order: OnceCell<HashMap<NodeId, usize>>,
    root: Option<NodeId>,
}

/// The context of an expression.
#[derive(Clone, Copy)]
struct Context {
    item: Item,
    position: usize,
    size: usize,
}

impl<'a> Run<'a> {
    pub fn new(document: &'a Document, namespaces: &'a [String], node: NodeId) -> (Self, Item) {
        let item = match document.data(node) {
            Some(NodeData::Attribute { owner: Some(owner), attribute }) => {
                let same = |a: &Attribute| {
                    a.namespace == attribute.namespace && a.local_name() == attribute.local_name()
                };
                let index = document.element(*owner).and_then(|e| e.attributes.iter().position(same));
                index.map_or(Item::Node(node), |index| Item::Attribute(*owner, index))
            }
            _ => Item::Node(node),
        };
        let root = match item {
            Item::Node(node) if matches!(document.data(node), Some(NodeData::Attribute { .. })) => None,
            Item::Node(node) | Item::Attribute(node, _) => Some(document.root_of(node)),
        };
        (Self { document, namespaces, order: OnceCell::new(), root }, item)
    }

    pub fn evaluate(&self, expr: &Expr, item: Item) -> Result<Found> {
        self.expr(expr, Context { item, position: 1, size: 1 })
    }

    fn expr(&self, expr: &Expr, context: Context) -> Result<Found> {
        Ok(match expr {
            Expr::Number(number) => Found::Number(*number),
            Expr::Text(text) => Found::Text(text.clone()),
            Expr::Negative(expr) => Found::Number(-self.number(&self.expr(expr, context)?)),
            Expr::Chain(first, rest) => {
                let mut left = self.expr(first, context)?;
                for (operator, right) in rest {
                    // These do not look further than they need to.
                    if let Operator::Or | Operator::And = operator {
                        let is_enough = self.truth(&left) == (*operator == Operator::Or);
                        left = Found::Truth(if is_enough {
                            *operator == Operator::Or
                        } else {
                            self.truth(&self.expr(right, context)?)
                        });
                        continue;
                    }
                    left = self.combined(*operator, left, self.expr(right, context)?)?;
                }
                left
            }
            Expr::Call(function, arguments) => self.call(*function, arguments, context)?,
            Expr::Path { absolute, steps } => {
                let start = if *absolute { self.root.map(Item::Node) } else { Some(context.item) };
                Found::Nodes(self.steps(start.into_iter().collect(), steps)?)
            }
            Expr::From { start, predicates, steps } => {
                let mut nodes = nodes(self.expr(start, context)?)?;
                for predicate in predicates {
                    nodes = self.filtered(nodes, predicate)?;
                }
                Found::Nodes(self.steps(nodes, steps)?)
            }
        })
    }

    fn combined(&self, operator: Operator, left: Found, right: Found) -> Result<Found> {
        let numbers = |f: fn(f64, f64) -> f64| Found::Number(f(self.number(&left), self.number(&right)));
        Ok(match operator {
            Operator::Add => numbers(|a, b| a + b),
            Operator::Subtract => numbers(|a, b| a - b),
            Operator::Multiply => numbers(|a, b| a * b),
            Operator::Divide => numbers(|a, b| a / b),
            Operator::Remainder => numbers(|a, b| a % b),
            Operator::Union => {
                let mut all = nodes(left)?;
                all.extend(nodes(right)?);
                Found::Nodes(self.in_order(all))
            }
            _ => Found::Truth(self.compare(operator, &left, &right)),
        })
    }

    /// <https://www.w3.org/TR/1999/REC-xpath-19991116/#booleans>
    fn compare(&self, operator: Operator, left: &Found, right: &Found) -> bool {
        let is_equality = matches!(operator, Operator::Equal | Operator::NotEqual);
        let numbers = |a: f64, b: f64| match operator {
            Operator::Equal => a == b,
            Operator::NotEqual => a != b,
            Operator::Less => a < b,
            Operator::LessOrEqual => a <= b,
            Operator::Greater => a > b,
            _ => a >= b,
        };
        let texts = |a: &str, b: &str| {
            if is_equality {
                (a == b) == (operator == Operator::Equal)
            } else {
                numbers(number(a), number(b))
            }
        };
        match (left, right) {
            (Found::Truth(_), _) | (_, Found::Truth(_)) => {
                numbers(f64::from(self.truth(left)), f64::from(self.truth(right)))
            }
            (Found::Nodes(left), Found::Nodes(right)) => {
                let right: Vec<String> = right.iter().map(|item| self.text_of(*item)).collect();
                left.iter().any(|item| {
                    let left = self.text_of(*item);
                    right.iter().any(|right| texts(&left, right))
                })
            }
            (Found::Nodes(left), Found::Number(right)) => {
                left.iter().any(|item| numbers(number(&self.text_of(*item)), *right))
            }
            (Found::Number(left), Found::Nodes(right)) => {
                right.iter().any(|item| numbers(*left, number(&self.text_of(*item))))
            }
            (Found::Nodes(left), Found::Text(right)) => {
                left.iter().any(|item| texts(&self.text_of(*item), right))
            }
            (Found::Text(left), Found::Nodes(right)) => {
                right.iter().any(|item| texts(left, &self.text_of(*item)))
            }
            (Found::Text(left), Found::Text(right)) => texts(left, right),
            _ => numbers(self.number(left), self.number(right)),
        }
    }

    pub fn truth(&self, found: &Found) -> bool {
        match found {
            Found::Nodes(nodes) => !nodes.is_empty(),
            Found::Number(number) => *number != 0.0 && !number.is_nan(),
            Found::Text(text) => !text.is_empty(),
            Found::Truth(truth) => *truth,
        }
    }

    pub fn number(&self, found: &Found) -> f64 {
        match found {
            Found::Number(number) => *number,
            Found::Truth(truth) => f64::from(*truth),
            _ => number(&self.text(found)),
        }
    }

    pub fn text(&self, found: &Found) -> String {
        match found {
            Found::Nodes(nodes) => nodes.first().map(|item| self.text_of(*item)).unwrap_or_default(),
            Found::Number(number) if *number == 0.0 => "0".to_owned(),
            Found::Number(number) if number.is_infinite() => {
                if *number > 0.0 { "Infinity" } else { "-Infinity" }.to_owned()
            }
            // This never has an exponent.
            Found::Number(number) => number.to_string(),
            Found::Text(text) => text.clone(),
            Found::Truth(truth) => truth.to_string(),
        }
    }

    /// <https://www.w3.org/TR/1999/REC-xpath-19991116/#dt-string-value>
    fn text_of(&self, item: Item) -> String {
        let node = match item {
            Item::Node(node) => node,
            Item::Attribute(..) => return self.attribute(item).map(|a| a.value.clone()).unwrap_or_default(),
        };
        match self.document.data(node) {
            Some(NodeData::Text(text) | NodeData::CData(text) | NodeData::Comment(text)) => text.clone(),
            Some(NodeData::ProcessingInstruction { data, .. }) => data.clone(),
            Some(NodeData::Attribute { attribute, .. }) => attribute.value.clone(),
            _ => self.document.text_content(node),
        }
    }

    fn attribute(&self, item: Item) -> Option<&'a Attribute> {
        match item {
            Item::Attribute(element, index) => self.document.element(element)?.attributes.get(index),
            Item::Node(node) => match self.document.data(node)? {
                NodeData::Attribute { attribute, .. } => Some(attribute),
                _ => None,
            },
        }
    }

    /// Sorts nodes and takes out repetitions.
    fn in_order(&self, mut nodes: Vec<Item>) -> Vec<Item> {
        if nodes.len() < 2 {
            return nodes;
        }
        let order = self.order.get_or_init(|| {
            let all = self
                .root
                .into_iter()
                .flat_map(|root| std::iter::once(root).chain(self.document.descendants(root)));
            all.enumerate().map(|(index, node)| (node, index)).collect()
        });
        let place = |node: &NodeId| order.get(node).copied().unwrap_or(usize::MAX);
        nodes.sort_by_key(|item| match item {
            Item::Node(node) => (place(node), 0),
            Item::Attribute(element, index) => (place(element), index + 1),
        });
        nodes.dedup();
        nodes
    }

    fn steps(&self, mut nodes: Vec<Item>, steps: &[Step]) -> Result<Vec<Item>> {
        for step in steps {
            // One has its own in order. Several do too if none is in another.
            let is_simple = nodes.len() < 2 || step.axis == Axis::Attribute || step.axis == Axis::Itself;
            let mut next = Vec::new();
            for item in &nodes {
                let mut found = self.along(step, *item);
                for predicate in &step.predicates {
                    found = self.filtered(found, predicate)?;
                }
                let is_backwards = matches!(
                    step.axis,
                    Axis::Ancestor | Axis::AncestorOrSelf | Axis::Preceding | Axis::PrecedingSibling
                );
                if is_backwards {
                    found.reverse();
                }
                next.append(&mut found);
            }
            nodes = if is_simple { next } else { self.in_order(next) };
        }
        Ok(nodes)
    }

    /// The nodes for which a predicate holds. They come in the order of their
    /// axis.
    fn filtered(&self, nodes: Vec<Item>, predicate: &Expr) -> Result<Vec<Item>> {
        let size = nodes.len();
        if let Expr::Number(number) = predicate {
            return Ok(nodes
                .into_iter()
                .enumerate()
                .filter(|(i, _)| (i + 1) as f64 == *number)
                .map(|(_, n)| n)
                .collect());
        }
        let mut left = Vec::new();
        for (index, item) in nodes.into_iter().enumerate() {
            let position = index + 1;
            let holds = match self.expr(predicate, Context { item, position, size })? {
                Found::Number(number) => number == position as f64,
                found => self.truth(&found),
            };
            if holds {
                left.push(item);
            }
        }
        Ok(left)
    }

    /// What a step finds from a node, nearest first.
    fn along(&self, step: &Step, item: Item) -> Vec<Item> {
        let document = self.document;
        let (node, is_attribute) = match item {
            Item::Node(node) => (node, false),
            Item::Attribute(element, _) => (element, true),
        };
        let mut found = Vec::new();
        let mut add = |item: Item| {
            if self.passes(step, item) {
                found.push(item);
            }
        };
        let with_self = matches!(step.axis, Axis::Itself | Axis::AncestorOrSelf | Axis::DescendantOrSelf);
        if with_self {
            add(item);
        }
        let mut add_all =
            |nodes: &mut dyn Iterator<Item = NodeId>| nodes.for_each(|node| add(Item::Node(node)));
        let around = is_attribute.then_some(node);
        match step.axis {
            Axis::Itself | Axis::Namespace => {}
            Axis::Child if is_attribute => {}
            Axis::Child => add_all(&mut document.children(node)),
            Axis::Descendant | Axis::DescendantOrSelf if is_attribute => {}
            Axis::Descendant | Axis::DescendantOrSelf => add_all(&mut document.descendants(node)),
            Axis::Parent => add_all(&mut around.or_else(|| document.parent(node)).into_iter()),
            Axis::Ancestor | Axis::AncestorOrSelf => {
                add_all(&mut around.into_iter().chain(document.ancestors(node)));
            }
            Axis::FollowingSibling | Axis::PrecedingSibling if is_attribute => {}
            Axis::FollowingSibling => {
                add_all(&mut std::iter::successors(document.next_sibling(node), |n| {
                    document.next_sibling(*n)
                }));
            }
            Axis::PrecedingSibling => {
                add_all(&mut std::iter::successors(document.previous_sibling(node), |n| {
                    document.previous_sibling(*n)
                }))
            }
            Axis::Following => {
                // What is in the element comes after its attributes.
                let first =
                    if is_attribute { document.next_in_tree(node) } else { document.next_outside(node) };
                add_all(&mut std::iter::successors(first, |n| document.next_in_tree(*n)));
            }
            Axis::Preceding => {
                for inner in std::iter::once(node).chain(document.ancestors(node)) {
                    let mut before = document.previous_sibling(inner);
                    while let Some(sibling) = before {
                        let mut all: Vec<NodeId> =
                            std::iter::once(sibling).chain(document.descendants(sibling)).collect();
                        all.reverse();
                        add_all(&mut all.into_iter());
                        before = document.previous_sibling(sibling);
                    }
                }
            }
            Axis::Attribute => {
                let count =
                    document.element(node).filter(|_| !is_attribute).map_or(0, |e| e.attributes.len());
                (0..count).for_each(|index| add(Item::Attribute(node, index)));
            }
        }
        found
    }

    /// <https://www.w3.org/TR/1999/REC-xpath-19991116/#node-tests>
    fn passes(&self, step: &Step, item: Item) -> bool {
        if let Some(attribute) = self.attribute(item) {
            let namespace = attribute.namespace.as_deref().unwrap_or("");
            // Those that declare namespaces are none here.
            let is_real = namespace != Namespace::XMLNS;
            let is_main = step.axis == Axis::Attribute;
            return is_real
                && match &step.test {
                    Test::Node => true,
                    Test::Any => is_main,
                    Test::Space(prefix) => is_main && namespace == self.namespaces[*prefix],
                    Test::Name(prefix, name) => {
                        let wanted = prefix.map_or("", |prefix| &self.namespaces[prefix]);
                        let local = attribute.local_name();
                        let is_same = match item {
                            Item::Attribute(element, _) if prefix.is_none() && self.is_html(element) => {
                                name.eq_ignore_ascii_case(local)
                                    && !local.contains(|c: char| c.is_ascii_uppercase())
                            }
                            _ => name == local,
                        };
                        is_main && is_same && namespace == wanted
                    }
                    Test::Text | Test::Comment | Test::Instruction(_) => false,
                };
        }
        let Item::Node(node) = item else { return false };
        let Some(data) = self.document.data(node) else { return false };
        match (&step.test, data) {
            (_, NodeData::Doctype { .. }) => false,
            (Test::Node, _)
            | (Test::Text, NodeData::Text(_) | NodeData::CData(_))
            | (Test::Comment, NodeData::Comment(_))
            | (Test::Instruction(None), NodeData::ProcessingInstruction { .. }) => true,
            (Test::Instruction(Some(wanted)), NodeData::ProcessingInstruction { target, .. }) => {
                target == wanted
            }
            (_, NodeData::Element(_)) if step.axis == Axis::Attribute => false,
            (Test::Any, NodeData::Element(_)) => true,
            (Test::Space(prefix), NodeData::Element(element)) => {
                element.namespace.uri().unwrap_or("") == self.namespaces[*prefix]
            }
            (Test::Name(Some(prefix), name), NodeData::Element(element)) => {
                let is_same = if self.is_html(node) {
                    name.eq_ignore_ascii_case(&element.name)
                } else {
                    *name == element.name
                };
                is_same && element.namespace.uri().unwrap_or("") == self.namespaces[*prefix]
            }
            // Without a prefix, HTML documents mean HTML elements.
            (Test::Name(None, name), NodeData::Element(element)) => {
                if self.is_html(node) {
                    name.eq_ignore_ascii_case(&element.name)
                } else {
                    element.namespace == Namespace::None && *name == element.name
                }
            }
            _ => false,
        }
    }

    /// Whether a node is an HTML element in an HTML document.
    fn is_html(&self, node: NodeId) -> bool {
        self.document.element(node).is_some_and(|e| e.namespace == Namespace::Html)
            && !self.document.kind(self.document.owner(node)).xml
    }

    /// <https://www.w3.org/TR/1999/REC-xpath-19991116/#corelib>
    fn call(&self, function: Function, arguments: &[Expr], context: Context) -> Result<Found> {
        let own = || Found::Nodes(vec![context.item]);
        let argument =
            |index: usize| arguments.get(index).map_or_else(|| Ok(own()), |a| self.expr(a, context));
        let text = |index: usize| argument(index).map(|found| self.text(&found));
        let number = |index: usize| argument(index).map(|found| self.number(&found));
        let first = || Ok(nodes(argument(0)?)?.first().copied());
        Ok(match function {
            Function::Last => Found::Number(context.size as f64),
            Function::Position => Found::Number(context.position as f64),
            Function::Count => Found::Number(nodes(argument(0)?)?.len() as f64),
            Function::Id => Found::Nodes(self.by_id(&argument(0)?)),
            Function::LocalName => {
                Found::Text(first()?.map(|item| self.name(item, false)).unwrap_or_default())
            }
            Function::Name => Found::Text(first()?.map(|item| self.name(item, true)).unwrap_or_default()),
            Function::NamespaceUri => {
                Found::Text(first()?.map(|item| self.namespace(item)).unwrap_or_default())
            }
            Function::String => Found::Text(text(0)?),
            Function::Concat => {
                Found::Text((0..arguments.len()).map(text).collect::<Result<Vec<String>>>()?.concat())
            }
            Function::StartsWith => Found::Truth(text(0)?.starts_with(&text(1)?)),
            Function::Contains => Found::Truth(text(0)?.contains(&text(1)?)),
            Function::SubstringBefore => Found::Text(
                text(0)?.split_once(&text(1)?).map(|(before, _)| before.to_owned()).unwrap_or_default(),
            ),
            Function::SubstringAfter => Found::Text(
                text(0)?.split_once(&text(1)?).map(|(_, after)| after.to_owned()).unwrap_or_default(),
            ),
            Function::Substring => {
                let (text, start) = (text(0)?, round(number(1)?));
                let end = if arguments.len() > 2 { start + round(number(2)?) } else { f64::INFINITY };
                let is_in = |index: usize| (index + 1) as f64 >= start && ((index + 1) as f64) < end;
                Found::Text(
                    text.chars().enumerate().filter(|(index, _)| is_in(*index)).map(|(_, c)| c).collect(),
                )
            }
            Function::StringLength => Found::Number(text(0)?.chars().count() as f64),
            Function::NormalizeSpace => Found::Text(
                text(0)?.split(is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" "),
            ),
            Function::Translate => {
                let (from, to) = (text(1)?, text(2)?);
                let mut map = HashMap::new();
                let mut to = to.chars();
                for c in from.chars() {
                    let into = to.next();
                    map.entry(c).or_insert(into);
                }
                Found::Text(
                    text(0)?.chars().filter_map(|c| map.get(&c).copied().unwrap_or(Some(c))).collect(),
                )
            }
            Function::Boolean => Found::Truth(self.truth(&argument(0)?)),
            Function::Not => Found::Truth(!self.truth(&argument(0)?)),
            Function::True => Found::Truth(true),
            Function::False => Found::Truth(false),
            Function::Lang => Found::Truth(self.is_in_language(context.item, &text(0)?)),
            Function::Number => Found::Number(number(0)?),
            Function::Sum => {
                let all = nodes(argument(0)?)?;
                Found::Number(all.iter().fold(0.0, |sum, item| sum + self::number(&self.text_of(*item))))
            }
            Function::Floor => Found::Number(number(0)?.floor()),
            Function::Ceiling => Found::Number(number(0)?.ceil()),
            Function::Round => Found::Number(round(number(0)?)),
        })
    }

    /// The first element with each of the ids.
    fn by_id(&self, ids: &Found) -> Vec<Item> {
        let texts = match ids {
            Found::Nodes(nodes) => nodes.iter().map(|item| self.text_of(*item)).collect(),
            other => vec![self.text(other)],
        };
        let mut wanted: HashSet<&str> = texts.iter().flat_map(|text| text.split(is_space)).collect();
        wanted.remove("");
        let all = self
            .root
            .into_iter()
            .flat_map(|root| std::iter::once(root).chain(self.document.descendants(root)));
        let id = |node: NodeId| self.document.element(node).and_then(|e| e.attr("id"));
        all.filter(|node| id(*node).is_some_and(|id| wanted.remove(id))).map(Item::Node).collect()
    }

    fn name(&self, item: Item, with_prefix: bool) -> String {
        if let Some(attribute) = self.attribute(item) {
            return if with_prefix { attribute.name.clone() } else { attribute.local_name().to_owned() };
        }
        let Item::Node(node) = item else { return String::new() };
        match self.document.data(node) {
            Some(NodeData::Element(element)) => match &element.prefix {
                Some(prefix) if with_prefix => format!("{prefix}:{}", element.name),
                _ => element.name.clone(),
            },
            Some(NodeData::ProcessingInstruction { target, .. }) => target.clone(),
            _ => String::new(),
        }
    }

    fn namespace(&self, item: Item) -> String {
        if let Some(attribute) = self.attribute(item) {
            return attribute.namespace.as_deref().unwrap_or_default().to_owned();
        }
        let Item::Node(node) = item else { return String::new() };
        self.document.element(node).and_then(|e| e.namespace.uri()).unwrap_or_default().to_owned()
    }

    fn is_in_language(&self, item: Item, wanted: &str) -> bool {
        let (Item::Node(node) | Item::Attribute(node, _)) = item;
        let language = std::iter::once(node).chain(self.document.ancestors(node)).find_map(|node| {
            let is_language =
                |a: &&Attribute| a.namespace.as_deref() == Some(Namespace::XML) && a.local_name() == "lang";
            self.document.element(node)?.attributes.iter().find(is_language)
        });
        language.is_some_and(|language| {
            let (start, rest) = language.value.split_at_checked(wanted.len()).unwrap_or_default();
            start.eq_ignore_ascii_case(wanted)
                && !language.value.is_empty()
                && (rest.is_empty() || rest.starts_with('-'))
        })
    }
}

fn nodes(found: Found) -> Result<Vec<Item>> {
    match found {
        Found::Nodes(nodes) => Ok(nodes),
        _ => Err(NotNodes),
    }
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// <https://www.w3.org/TR/1999/REC-xpath-19991116/#function-number>
fn number(text: &str) -> f64 {
    let text = text.trim_matches(is_space);
    let digits = text.strip_prefix('-').unwrap_or(text);
    let is_number = digits.chars().all(|c| c.is_ascii_digit() || c == '.')
        && digits.contains(|c: char| c.is_ascii_digit())
        && digits.matches('.').count() < 2;
    if is_number { text.parse().unwrap_or(f64::NAN) } else { f64::NAN }
}

/// Halves go up.
fn round(number: f64) -> f64 {
    (number + 0.5).floor()
}
