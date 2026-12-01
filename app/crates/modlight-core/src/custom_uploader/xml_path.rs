//! `{xml:...}`: XPath 1.0 over a document, the first node it selects
//! (`XPathDocument` and `SelectSingleNode`).
//!
//! Supported: absolute and relative paths, `//`, every axis but `namespace`, name tests
//! (`name`, `*`), node tests (`text()`, `node()`, `comment()`, `processing-instruction()`),
//! predicates, `|`, the operators `or and = != < <= > >= + - * div mod`, and the functions
//! `last position count local-name namespace-uri name string concat starts-with contains
//! substring-before substring-after substring string-length normalize-space translate
//! boolean not true false number sum floor ceiling round`.
//!
//! Refused with a sentence: variables, the `namespace` axis, `id()`, `lang()`, names with a
//! prefix (the original has no namespaces declared for a path either: an element in a
//! namespace is reached by `local-name()`), an expression that does not select nodes, and
//! documents whose DOCTYPE has an internal subset (a plain one is passed over).
//!
//! White space between elements is not a text node, as in `XPathDocument`, unless
//! `xml:space="preserve"` asks for it. Work is bounded by a [`Budget`].

use roxmltree::{Document, Node, NodeType, ParsingOptions};

use super::limits::Budget;

/// How deep an expression may nest.
const MAX_DEPTH: usize = 40;

/// How many nodes a document may have.
const MAX_NODES: u32 = 2_000_000;

/// How deep elements may nest: the reader of the document calls itself for each level.
const MAX_ELEMENT_DEPTH: usize = 256;

/// How many attributes an element may have (the reader compares each with all the others)
/// and how many namespaces a document may declare (it copies them to each element that
/// declares one).
const MAX_ATTRIBUTES: usize = 1000;

const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";

/// The value of the first node `path` selects in the document `xml`, or `None` when it
/// selects none.
pub fn select_single_node(xml: &str, path: &str) -> Result<Option<String>, String> {
    let expression = parse(path)?;
    let xml = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    check_shape(xml)?;
    let options = ParsingOptions {
        // A DOCTYPE without a subset of its own declares nothing (and nothing it points at
        // is ever read); one with a subset could declare entities, and is refused.
        allow_dtd: plain_doctype(xml),
        nodes_limit: MAX_NODES,
    };
    let document = Document::parse_with_options(xml, options).map_err(document_error)?;
    let mut run = Run {
        budget: Budget::default(),
    };
    let context = Context {
        node: Place::Node(document.root()),
        position: 1,
        size: 1,
    };
    match run.value(&expression, context)? {
        Value::Nodes(nodes) => match nodes.first() {
            Some(node) => Ok(Some(run.text(*node)?)),
            None => Ok(None),
        },
        _ => Err("Expression must evaluate to a node-set.".into()),
    }
}

/// Whether `path` can be parsed (the import's check).
pub fn check(path: &str) -> Result<(), String> {
    parse(path).map(|_| ())
}

/// Refuse a document whose shape alone would use up the stack, the memory or the time of
/// the one that reads it. What is not well-formed is the reader's business: it stops at
/// the same place.
fn check_shape(xml: &str) -> Result<(), String> {
    let too_large = || Err("The XML document is too large.".to_string());
    if xml.matches("xmlns").nth(MAX_ATTRIBUTES).is_some() {
        return too_large();
    }
    let bytes = xml.as_bytes();
    let after = |from: usize, end: &str| {
        xml.get(from..)
            .and_then(|rest| rest.find(end))
            .map_or(bytes.len(), |at| from + at + end.len())
    };
    let mut depth = 0usize;
    let mut at = 0;
    while let Some(next) = bytes[at..].iter().position(|b| *b == b'<') {
        at += next;
        let rest = &bytes[at..];
        if rest.starts_with(b"<!--") {
            at = after(at + 4, "-->");
        } else if rest.starts_with(b"<![CDATA[") {
            at = after(at + 9, "]]>");
        } else if rest.starts_with(b"<?") {
            at = after(at + 2, "?>");
        } else if rest.starts_with(b"</") {
            depth = depth.saturating_sub(1);
            at += 2;
        } else {
            // To the end of the tag; `>` may stand in an attribute.
            let mut quote = None;
            let mut attributes = 0;
            let mut end = at + 1;
            while let Some(byte) = bytes.get(end) {
                match (quote, byte) {
                    (None, b'>') => break,
                    (None, b'"' | b'\'') => {
                        quote = Some(*byte);
                        attributes += 1;
                        if attributes > MAX_ATTRIBUTES {
                            return too_large();
                        }
                    }
                    (Some(open), byte) if open == *byte => quote = None,
                    _ => {}
                }
                end += 1;
            }
            if bytes.get(end - 1) != Some(&b'/') {
                depth += 1;
                if depth > MAX_ELEMENT_DEPTH {
                    return Err("The XML document is nested too deeply.".into());
                }
            }
            at = end.min(bytes.len());
        }
    }
    Ok(())
}

/// Whether the document's DOCTYPE, if it has one, has no internal subset.
fn plain_doctype(xml: &str) -> bool {
    let Some(at) = xml.find("<!DOCTYPE") else {
        return true;
    };
    let mut quote = None;
    for byte in xml.as_bytes()[at..].iter().copied() {
        match (quote, byte) {
            (None, b'[') => return false,
            (None, b'>') => return !xml[at + 1..].contains("<!DOCTYPE"),
            (None, b'"' | b'\'') => quote = Some(byte),
            (Some(open), byte) if open == byte => quote = None,
            _ => {}
        }
    }
    false
}

fn document_error(error: roxmltree::Error) -> String {
    match error {
        roxmltree::Error::DtdDetected => {
            "The XML document has a DTD, which is not supported.".into()
        }
        roxmltree::Error::NodesLimitReached => "The XML document is too large.".into(),
        // Positions and names only: what roxmltree quotes is the host's answer.
        other => format!("The response is not valid XML: {other}"),
    }
}

// ---------------------------------------------------------------------- the expression

#[derive(Clone, Copy, Debug, PartialEq)]
enum Axis {
    Ancestor,
    AncestorOrSelf,
    Attribute,
    Child,
    Descendant,
    DescendantOrSelf,
    Following,
    FollowingSibling,
    Parent,
    Preceding,
    PrecedingSibling,
    Own,
}

#[derive(Clone, Debug, PartialEq)]
enum Test {
    Any,
    Name(String),
    Node,
    Text,
    Comment,
    Instruction(Option<String>),
}

#[derive(Debug)]
struct Step {
    axis: Axis,
    test: Test,
    predicates: Vec<Expression>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Operator {
    Or,
    And,
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
    Union,
}

#[derive(Debug)]
enum Expression {
    Binary(Operator, Box<Expression>, Box<Expression>),
    Negate(Box<Expression>),
    Text(String),
    Number(f64),
    Call(Function, Vec<Expression>),
    /// Where it starts (`None`: the context node, or the root when absolute), its filter's
    /// predicates, and the steps.
    Path {
        start: Option<Box<Expression>>,
        predicates: Vec<Expression>,
        absolute: bool,
        steps: Vec<Step>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Function {
    Last,
    Position,
    Count,
    LocalName,
    NamespaceUri,
    Name,
    String,
    Concat,
    StartsWith,
    Contains,
    SubstringBefore,
    SubstringAfter,
    Substring,
    StringLength,
    NormalizeSpace,
    Translate,
    Boolean,
    Not,
    True,
    False,
    Number,
    Sum,
    Floor,
    Ceiling,
    Round,
}

/// Each function with the fewest and the most arguments it takes.
const FUNCTIONS: &[(&str, Function, usize, usize)] = &[
    ("last", Function::Last, 0, 0),
    ("position", Function::Position, 0, 0),
    ("count", Function::Count, 1, 1),
    ("local-name", Function::LocalName, 0, 1),
    ("namespace-uri", Function::NamespaceUri, 0, 1),
    ("name", Function::Name, 0, 1),
    ("string", Function::String, 0, 1),
    ("concat", Function::Concat, 2, 64),
    ("starts-with", Function::StartsWith, 2, 2),
    ("contains", Function::Contains, 2, 2),
    ("substring-before", Function::SubstringBefore, 2, 2),
    ("substring-after", Function::SubstringAfter, 2, 2),
    ("substring", Function::Substring, 2, 3),
    ("string-length", Function::StringLength, 0, 1),
    ("normalize-space", Function::NormalizeSpace, 0, 1),
    ("translate", Function::Translate, 3, 3),
    ("boolean", Function::Boolean, 1, 1),
    ("not", Function::Not, 1, 1),
    ("true", Function::True, 0, 0),
    ("false", Function::False, 0, 0),
    ("number", Function::Number, 0, 1),
    ("sum", Function::Sum, 1, 1),
    ("floor", Function::Floor, 1, 1),
    ("ceiling", Function::Ceiling, 1, 1),
    ("round", Function::Round, 1, 1),
];

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Name(String),
    Text(String),
    Number(f64),
    /// Punctuation and operators other than the named ones.
    Sign(&'static str),
    Operator(Operator),
}

const SIGNS: &[&str] = &[
    "::", "//", "..", "!=", "<=", ">=", "(", ")", "[", "]", ".", "@", ",", "/", "|", "+", "-", "=",
    "<", ">", "*",
];

fn tokens(path: &str) -> Result<Vec<Token>, String> {
    let mut out: Vec<Token> = Vec::new();
    let mut rest = path;
    while let Some(c) = rest.chars().next() {
        if c.is_whitespace() {
            rest = &rest[c.len_utf8()..];
            continue;
        }
        if c == '"' || c == '\'' {
            let end = rest[1..]
                .find(c)
                .ok_or("The XPath has a text that is not closed.")?;
            out.push(Token::Text(rest[1..1 + end].to_string()));
            rest = &rest[end + 2..];
            continue;
        }
        let second_is_digit = rest[c.len_utf8()..]
            .chars()
            .next()
            .is_some_and(|d| d.is_ascii_digit());
        if c.is_ascii_digit() || (c == '.' && second_is_digit) {
            let end = rest
                .find(|d: char| !d.is_ascii_digit() && d != '.')
                .unwrap_or(rest.len());
            let text = &rest[..end];
            out.push(Token::Number(text.parse().map_err(|_| {
                "The XPath has a number that is not one.".to_string()
            })?));
            rest = &rest[end..];
            continue;
        }
        // A name or `*` is an operator after anything an operand can end with.
        let after_operand = match out.last() {
            None | Some(Token::Operator(_)) => false,
            Some(Token::Sign(sign)) => matches!(*sign, ")" | "]" | "." | ".." | "*"),
            Some(_) => true,
        };
        if c.is_alphabetic() || c == '_' {
            let end = rest
                .find(|d: char| !(d.is_alphanumeric() || matches!(d, '_' | '-' | '.')))
                .unwrap_or(rest.len());
            let name = &rest[..end];
            rest = &rest[end..];
            let operator = match name {
                "or" => Some(Operator::Or),
                "and" => Some(Operator::And),
                "div" => Some(Operator::Divide),
                "mod" => Some(Operator::Modulo),
                _ => None,
            };
            match operator.filter(|_| after_operand) {
                Some(operator) => out.push(Token::Operator(operator)),
                None => out.push(Token::Name(name.to_string())),
            }
            continue;
        }
        let Some(sign) = SIGNS.iter().find(|sign| rest.starts_with(**sign)) else {
            return Err(match c {
                '$' => "The XPath has a variable, which is not supported.".into(),
                ':' => "The XPath has a name with a prefix, which is not supported.".into(),
                c => format!("The XPath has an unexpected character: {c}"),
            });
        };
        rest = &rest[sign.len()..];
        out.push(match *sign {
            "*" if after_operand => Token::Operator(Operator::Multiply),
            "|" => Token::Operator(Operator::Union),
            "+" => Token::Operator(Operator::Add),
            "-" => Token::Operator(Operator::Subtract),
            "=" => Token::Operator(Operator::Equal),
            "!=" => Token::Operator(Operator::NotEqual),
            "<" => Token::Operator(Operator::Less),
            "<=" => Token::Operator(Operator::LessOrEqual),
            ">" => Token::Operator(Operator::Greater),
            ">=" => Token::Operator(Operator::GreaterOrEqual),
            sign => Token::Sign(sign),
        });
    }
    Ok(out)
}

fn parse(path: &str) -> Result<Expression, String> {
    let mut parser = Parser {
        tokens: tokens(path)?,
        at: 0,
        depth: 0,
    };
    let expression = parser.binary(0)?;
    if parser.at != parser.tokens.len() {
        return Err("The XPath is not valid.".into());
    }
    Ok(expression)
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
}

/// The operators that bind alike, loosest first.
const LEVELS: &[&[Operator]] = &[
    &[Operator::Or],
    &[Operator::And],
    &[Operator::Equal, Operator::NotEqual],
    &[
        Operator::Less,
        Operator::LessOrEqual,
        Operator::Greater,
        Operator::GreaterOrEqual,
    ],
    &[Operator::Add, Operator::Subtract],
    &[Operator::Multiply, Operator::Divide, Operator::Modulo],
];

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn sign(&mut self, sign: &str) -> bool {
        let found = matches!(self.peek(), Some(Token::Sign(s)) if *s == sign);
        if found {
            self.at += 1;
        }
        found
    }

    fn need(&mut self, sign: &str) -> Result<(), String> {
        if self.sign(sign) {
            Ok(())
        } else {
            Err(format!("The XPath is not valid: '{sign}' is missing."))
        }
    }

    fn binary(&mut self, level: usize) -> Result<Expression, String> {
        let Some(operators) = LEVELS.get(level) else {
            return self.unary();
        };
        self.depth += 1;
        if self.depth > MAX_DEPTH * LEVELS.len() {
            return Err("The XPath is nested too deeply.".into());
        }
        let mut left = self.binary(level + 1)?;
        let mut chained = 0;
        while let Some(Token::Operator(operator)) = self.peek()
            && operators.contains(operator)
        {
            let operator = *operator;
            self.at += 1;
            // A chain nests to the left, one level for each operator.
            chained += 1;
            if chained > MAX_DEPTH {
                return Err("The XPath is nested too deeply.".into());
            }
            let right = self.binary(level + 1)?;
            left = Expression::Binary(operator, Box::new(left), Box::new(right));
        }
        self.depth -= 1;
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expression, String> {
        let mut negate = false;
        while self.peek() == Some(&Token::Operator(Operator::Subtract)) {
            self.at += 1;
            negate = !negate;
        }
        let mut left = self.path()?;
        let mut chained = 0;
        while self.peek() == Some(&Token::Operator(Operator::Union)) {
            self.at += 1;
            chained += 1;
            if chained > MAX_DEPTH {
                return Err("The XPath is nested too deeply.".into());
            }
            let right = self.path()?;
            left = Expression::Binary(Operator::Union, Box::new(left), Box::new(right));
        }
        Ok(if negate {
            Expression::Negate(Box::new(left))
        } else {
            left
        })
    }

    fn path(&mut self) -> Result<Expression, String> {
        match self.peek() {
            Some(Token::Text(text)) => {
                let text = text.clone();
                self.at += 1;
                self.filter(Expression::Text(text))
            }
            Some(Token::Number(value)) => {
                let value = *value;
                self.at += 1;
                self.filter(Expression::Number(value))
            }
            Some(Token::Sign("(")) => {
                self.at += 1;
                let inner = self.binary(0)?;
                self.need(")")?;
                self.filter(inner)
            }
            Some(Token::Name(name)) if self.is_call(name) => {
                let name = name.clone();
                self.at += 2;
                let call = self.call(&name)?;
                self.filter(call)
            }
            _ => {
                let mut steps = Vec::new();
                let absolute = if self.sign("//") {
                    steps.push(anything_below());
                    true
                } else {
                    self.sign("/")
                };
                if absolute && steps.is_empty() && !self.starts_step() {
                    return Ok(Expression::Path {
                        start: None,
                        predicates: Vec::new(),
                        absolute,
                        steps,
                    });
                }
                self.steps(&mut steps)?;
                Ok(Expression::Path {
                    start: None,
                    predicates: Vec::new(),
                    absolute,
                    steps,
                })
            }
        }
    }

    /// A name before `(` is a function, unless it is a kind of node.
    fn is_call(&self, name: &str) -> bool {
        self.tokens.get(self.at + 1) == Some(&Token::Sign("("))
            && !matches!(name, "node" | "text" | "comment" | "processing-instruction")
    }

    fn starts_step(&self) -> bool {
        matches!(
            self.peek(),
            Some(Token::Name(_)) | Some(Token::Sign("*" | "@" | "." | ".."))
        )
    }

    /// What may follow a primary expression: predicates, then steps.
    fn filter(&mut self, primary: Expression) -> Result<Expression, String> {
        let predicates = self.predicates()?;
        let mut steps = Vec::new();
        if self.sign("//") {
            steps.push(anything_below());
            self.steps(&mut steps)?;
        } else if self.sign("/") {
            self.steps(&mut steps)?;
        }
        if predicates.is_empty() && steps.is_empty() {
            return Ok(primary);
        }
        Ok(Expression::Path {
            start: Some(Box::new(primary)),
            predicates,
            absolute: false,
            steps,
        })
    }

    fn steps(&mut self, steps: &mut Vec<Step>) -> Result<(), String> {
        loop {
            steps.push(self.step()?);
            if self.sign("//") {
                steps.push(anything_below());
            } else if !self.sign("/") {
                return Ok(());
            }
        }
    }

    fn step(&mut self) -> Result<Step, String> {
        if self.sign(".") {
            return Ok(Step {
                axis: Axis::Own,
                test: Test::Node,
                predicates: Vec::new(),
            });
        }
        if self.sign("..") {
            return Ok(Step {
                axis: Axis::Parent,
                test: Test::Node,
                predicates: Vec::new(),
            });
        }
        let mut axis = Axis::Child;
        if self.sign("@") {
            axis = Axis::Attribute;
        } else if let Some(Token::Name(name)) = self.peek()
            && self.tokens.get(self.at + 1) == Some(&Token::Sign("::"))
        {
            axis = match name.as_str() {
                "ancestor" => Axis::Ancestor,
                "ancestor-or-self" => Axis::AncestorOrSelf,
                "attribute" => Axis::Attribute,
                "child" => Axis::Child,
                "descendant" => Axis::Descendant,
                "descendant-or-self" => Axis::DescendantOrSelf,
                "following" => Axis::Following,
                "following-sibling" => Axis::FollowingSibling,
                "parent" => Axis::Parent,
                "preceding" => Axis::Preceding,
                "preceding-sibling" => Axis::PrecedingSibling,
                "self" => Axis::Own,
                _ => return Err("The XPath has an axis that is not supported.".into()),
            };
            self.at += 2;
        }
        let test = match self.peek().cloned() {
            Some(Token::Sign("*")) => {
                self.at += 1;
                Test::Any
            }
            Some(Token::Name(name)) => {
                self.at += 1;
                if self.sign("(") {
                    let test = match name.as_str() {
                        "node" => Test::Node,
                        "text" => Test::Text,
                        "comment" => Test::Comment,
                        "processing-instruction" => match self.peek().cloned() {
                            Some(Token::Text(target)) => {
                                self.at += 1;
                                Test::Instruction(Some(target))
                            }
                            _ => Test::Instruction(None),
                        },
                        _ => return Err("The XPath is not valid.".into()),
                    };
                    self.need(")")?;
                    test
                } else {
                    Test::Name(name)
                }
            }
            _ => return Err("The XPath is not valid: a step is missing.".into()),
        };
        Ok(Step {
            axis,
            test,
            predicates: self.predicates()?,
        })
    }

    fn predicates(&mut self) -> Result<Vec<Expression>, String> {
        let mut predicates = Vec::new();
        while self.sign("[") {
            predicates.push(self.binary(0)?);
            self.need("]")?;
        }
        Ok(predicates)
    }

    fn call(&mut self, name: &str) -> Result<Expression, String> {
        let Some((_, function, least, most)) = FUNCTIONS.iter().find(|(n, ..)| *n == name) else {
            return Err(format!(
                "The XPath calls a function that is not supported: {name}()"
            ));
        };
        let mut arguments = Vec::new();
        if !self.sign(")") {
            loop {
                arguments.push(self.binary(0)?);
                if self.sign(")") {
                    break;
                }
                self.need(",")?;
            }
        }
        if arguments.len() < *least || arguments.len() > *most {
            return Err(format!(
                "The XPath calls {name}() with the wrong number of arguments."
            ));
        }
        Ok(Expression::Call(*function, arguments))
    }
}

/// `//`: `/descendant-or-self::node()/`.
fn anything_below() -> Step {
    Step {
        axis: Axis::DescendantOrSelf,
        test: Test::Node,
        predicates: Vec::new(),
    }
}

// ---------------------------------------------------------------------- the evaluation

/// A node, or an attribute (which is not one in `roxmltree`).
#[derive(Clone, Copy)]
enum Place<'a> {
    Node(Node<'a, 'a>),
    Attribute(Node<'a, 'a>, usize),
}

impl Place<'_> {
    /// Its place in the document.
    fn order(self) -> (u32, usize) {
        match self {
            Place::Node(node) => (node.id().get(), 0),
            Place::Attribute(node, index) => (node.id().get(), index + 1),
        }
    }
}

enum Value<'a> {
    Nodes(Vec<Place<'a>>),
    Text(String),
    Number(f64),
    Bool(bool),
}

#[derive(Clone, Copy)]
struct Context<'a> {
    node: Place<'a>,
    position: usize,
    size: usize,
}

struct Run {
    budget: Budget,
}

impl Run {
    fn value<'a>(
        &mut self,
        expression: &Expression,
        context: Context<'a>,
    ) -> Result<Value<'a>, String> {
        self.budget.step()?;
        Ok(match expression {
            Expression::Text(text) => Value::Text(text.clone()),
            Expression::Number(value) => Value::Number(*value),
            Expression::Negate(inner) => {
                let value = self.value(inner, context)?;
                Value::Number(-self.number(value)?)
            }
            Expression::Binary(operator, left, right) => {
                self.binary(*operator, left, right, context)?
            }
            Expression::Call(function, arguments) => self.call(*function, arguments, context)?,
            Expression::Path {
                start,
                predicates,
                absolute,
                steps,
            } => {
                let mut nodes = match start {
                    Some(start) => match self.value(start, context)? {
                        Value::Nodes(nodes) => nodes,
                        _ => return Err("Expression must evaluate to a node-set.".into()),
                    },
                    None if *absolute => vec![Place::Node(root_of(context.node))],
                    None => vec![context.node],
                };
                for predicate in predicates {
                    nodes = self.filter(nodes, predicate)?;
                }
                for step in steps {
                    let mut next: Vec<Place<'a>> = Vec::new();
                    for node in nodes {
                        let mut found = self.axis(step, node)?;
                        for predicate in &step.predicates {
                            found = self.filter(found, predicate)?;
                        }
                        next.append(&mut found);
                    }
                    self.budget.spend(next.len())?;
                    next.sort_by_key(|node| node.order());
                    next.dedup_by_key(|node| node.order());
                    nodes = next;
                }
                Value::Nodes(nodes)
            }
        })
    }

    /// The nodes a predicate lets through, counted in the order given (the axis's).
    fn filter<'a>(
        &mut self,
        nodes: Vec<Place<'a>>,
        predicate: &Expression,
    ) -> Result<Vec<Place<'a>>, String> {
        let size = nodes.len();
        let mut out = Vec::new();
        for (index, node) in nodes.into_iter().enumerate() {
            let context = Context {
                node,
                position: index + 1,
                size,
            };
            let kept = match self.value(predicate, context)? {
                Value::Number(number) => number == context.position as f64,
                other => self.boolean(other),
            };
            if kept {
                out.push(node);
            }
        }
        Ok(out)
    }

    /// The nodes of a step from `node`, in the order of its axis (backwards for the axes
    /// that look back).
    fn axis<'a>(&mut self, step: &Step, node: Place<'a>) -> Result<Vec<Place<'a>>, String> {
        let mut out = Vec::new();
        let mut consider = |run: &mut Run, place: Place<'a>| -> Result<(), String> {
            run.budget.step()?;
            if visible(place) && passes(&step.test, step.axis, place) {
                out.push(place);
            }
            Ok(())
        };
        let (own, attribute) = match node {
            Place::Node(node) => (node, None),
            Place::Attribute(node, index) => (node, Some(index)),
        };
        let parent = match attribute {
            Some(_) => Some(own),
            None => own.parent(),
        };
        match step.axis {
            Axis::Own => consider(self, node)?,
            Axis::Parent => {
                if let Some(parent) = parent {
                    consider(self, Place::Node(parent))?;
                }
            }
            Axis::Ancestor | Axis::AncestorOrSelf => {
                if step.axis == Axis::AncestorOrSelf {
                    consider(self, node)?;
                }
                let mut next = parent;
                while let Some(ancestor) = next {
                    consider(self, Place::Node(ancestor))?;
                    next = ancestor.parent();
                }
            }
            Axis::Attribute => {
                if attribute.is_none() {
                    for index in 0..own.attributes().len() {
                        consider(self, Place::Attribute(own, index))?;
                    }
                }
            }
            Axis::Child => {
                if attribute.is_none() {
                    for child in own.children() {
                        consider(self, Place::Node(child))?;
                    }
                }
            }
            Axis::Descendant | Axis::DescendantOrSelf => {
                if attribute.is_some() {
                    if step.axis == Axis::DescendantOrSelf {
                        consider(self, node)?;
                    }
                } else {
                    let skip = usize::from(step.axis == Axis::Descendant);
                    for below in own.descendants().skip(skip) {
                        consider(self, Place::Node(below))?;
                    }
                }
            }
            Axis::FollowingSibling => {
                if attribute.is_none() {
                    for sibling in own.next_siblings().skip(1) {
                        consider(self, Place::Node(sibling))?;
                    }
                }
            }
            Axis::PrecedingSibling => {
                if attribute.is_none() {
                    for sibling in own.prev_siblings().skip(1) {
                        consider(self, Place::Node(sibling))?;
                    }
                }
            }
            Axis::Following => {
                if attribute.is_some() {
                    for below in own.descendants().skip(1) {
                        consider(self, Place::Node(below))?;
                    }
                }
                let mut from = Some(own);
                while let Some(ancestor) = from {
                    for sibling in ancestor.next_siblings().skip(1) {
                        for below in sibling.descendants() {
                            consider(self, Place::Node(below))?;
                        }
                    }
                    from = ancestor.parent();
                }
            }
            Axis::Preceding => {
                let mut from = Some(own);
                while let Some(ancestor) = from {
                    for sibling in ancestor.prev_siblings().skip(1) {
                        let below: Vec<_> = sibling.descendants().collect();
                        for node in below.into_iter().rev() {
                            consider(self, Place::Node(node))?;
                        }
                    }
                    from = ancestor.parent();
                }
            }
        }
        Ok(out)
    }

    fn binary<'a>(
        &mut self,
        operator: Operator,
        left: &Expression,
        right: &Expression,
        context: Context<'a>,
    ) -> Result<Value<'a>, String> {
        let a = self.value(left, context)?;
        match operator {
            Operator::Or | Operator::And => {
                let first = self.boolean(a);
                if first == (operator == Operator::Or) {
                    return Ok(Value::Bool(first));
                }
                let b = self.value(right, context)?;
                return Ok(Value::Bool(self.boolean(b)));
            }
            _ => {}
        }
        let b = self.value(right, context)?;
        Ok(match operator {
            Operator::Union => match (a, b) {
                (Value::Nodes(mut a), Value::Nodes(mut b)) => {
                    a.append(&mut b);
                    self.budget.spend(a.len())?;
                    a.sort_by_key(|node| node.order());
                    a.dedup_by_key(|node| node.order());
                    Value::Nodes(a)
                }
                _ => return Err("Expression must evaluate to a node-set.".into()),
            },
            Operator::Add
            | Operator::Subtract
            | Operator::Multiply
            | Operator::Divide
            | Operator::Modulo => {
                let (a, b) = (self.number(a)?, self.number(b)?);
                Value::Number(match operator {
                    Operator::Add => a + b,
                    Operator::Subtract => a - b,
                    Operator::Multiply => a * b,
                    Operator::Divide => a / b,
                    _ => a % b,
                })
            }
            _ => Value::Bool(self.compare(operator, a, b)?),
        })
    }

    fn compare(&mut self, operator: Operator, a: Value<'_>, b: Value<'_>) -> Result<bool, String> {
        // Node sets compare node by node; a boolean on the other side takes them whole.
        match (a, b) {
            (Value::Nodes(a), Value::Nodes(b)) => {
                let b: Vec<String> = b
                    .into_iter()
                    .map(|node| self.text(node))
                    .collect::<Result<_, _>>()?;
                for node in a {
                    let text = self.text(node)?;
                    for other in &b {
                        self.budget.step()?;
                        if texts(operator, &text, other) {
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            }
            (Value::Nodes(nodes), other) => self.compare_nodes(operator, nodes, other, false),
            (other, Value::Nodes(nodes)) => self.compare_nodes(operator, nodes, other, true),
            (a, b) => self.compare_plain(operator, a, b),
        }
    }

    fn compare_nodes(
        &mut self,
        operator: Operator,
        nodes: Vec<Place<'_>>,
        other: Value<'_>,
        swapped: bool,
    ) -> Result<bool, String> {
        if let Value::Bool(other) = other {
            let own = !nodes.is_empty();
            let (a, b) = if swapped { (other, own) } else { (own, other) };
            return self.compare_plain(operator, Value::Bool(a), Value::Bool(b));
        }
        for node in nodes {
            let text = Value::Text(self.text(node)?);
            let copy = match &other {
                Value::Number(number) => Value::Number(*number),
                Value::Text(text) => Value::Text(text.clone()),
                _ => continue,
            };
            let matched = if swapped {
                self.compare_plain(operator, copy, text)?
            } else {
                self.compare_plain(operator, text, copy)?
            };
            if matched {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn compare_plain(
        &mut self,
        operator: Operator,
        a: Value<'_>,
        b: Value<'_>,
    ) -> Result<bool, String> {
        if matches!(operator, Operator::Equal | Operator::NotEqual) {
            let equal = match (&a, &b) {
                (Value::Bool(_), _) | (_, Value::Bool(_)) => self.boolean(a) == self.boolean(b),
                (Value::Number(_), _) | (_, Value::Number(_)) => {
                    self.number(a)? == self.number(b)?
                }
                (Value::Text(a), Value::Text(b)) => a == b,
                _ => false,
            };
            return Ok(equal == (operator == Operator::Equal));
        }
        let (a, b) = (self.number(a)?, self.number(b)?);
        Ok(numbers(operator, a, b))
    }

    fn call<'a>(
        &mut self,
        function: Function,
        arguments: &[Expression],
        context: Context<'a>,
    ) -> Result<Value<'a>, String> {
        let mut values = Vec::with_capacity(arguments.len());
        for argument in arguments {
            values.push(self.value(argument, context)?);
        }
        let mut values = values.into_iter();
        let own = Value::Nodes(vec![context.node]);
        Ok(match function {
            Function::Last => Value::Number(context.size as f64),
            Function::Position => Value::Number(context.position as f64),
            Function::True => Value::Bool(true),
            Function::False => Value::Bool(false),
            Function::Count => match values.next() {
                Some(Value::Nodes(nodes)) => Value::Number(nodes.len() as f64),
                _ => return Err("count() of the XPath needs nodes.".into()),
            },
            Function::Sum => match values.next() {
                Some(Value::Nodes(nodes)) => {
                    let mut sum = 0.0;
                    for node in nodes {
                        sum += number_of(&self.text(node)?);
                    }
                    Value::Number(sum)
                }
                _ => return Err("sum() of the XPath needs nodes.".into()),
            },
            Function::LocalName | Function::NamespaceUri | Function::Name => {
                let Value::Nodes(nodes) = values.next().unwrap_or(own) else {
                    return Err("The XPath asks for the name of something that has none.".into());
                };
                Value::Text(
                    nodes
                        .first()
                        .map(|node| match function {
                            Function::LocalName => local_name(*node),
                            Function::NamespaceUri => namespace(*node),
                            _ => full_name(*node),
                        })
                        .unwrap_or_default(),
                )
            }
            Function::String => {
                let value = values.next().unwrap_or(own);
                Value::Text(self.string(value)?)
            }
            Function::StringLength => {
                let value = values.next().unwrap_or(own);
                Value::Number(self.string(value)?.chars().count() as f64)
            }
            Function::NormalizeSpace => {
                let value = values.next().unwrap_or(own);
                let text = self.string(value)?;
                let words: Vec<&str> = text
                    .split([' ', '\t', '\r', '\n'])
                    .filter(|w| !w.is_empty())
                    .collect();
                Value::Text(words.join(" "))
            }
            Function::Number => {
                let value = values.next().unwrap_or(own);
                Value::Number(self.number(value)?)
            }
            Function::Boolean | Function::Not => {
                let value = values.next().unwrap_or(own);
                Value::Bool(self.boolean(value) == (function == Function::Boolean))
            }
            Function::Floor | Function::Ceiling | Function::Round => {
                let value = values.next().unwrap_or(own);
                let number = self.number(value)?;
                Value::Number(match function {
                    Function::Floor => number.floor(),
                    Function::Ceiling => number.ceil(),
                    _ => (number + 0.5).floor(),
                })
            }
            Function::Concat => {
                let mut out = String::new();
                for value in values {
                    out.push_str(&self.string(value)?);
                    self.budget.spend(out.len() / 256 + 1)?;
                }
                Value::Text(out)
            }
            _ => {
                let mut texts = Vec::new();
                let mut numbers = Vec::new();
                for (index, value) in values.enumerate() {
                    if function == Function::Substring && index > 0 {
                        numbers.push(self.number(value)?);
                    } else {
                        texts.push(self.string(value)?);
                    }
                }
                let text = |index: usize| texts.get(index).map(String::as_str).unwrap_or_default();
                match function {
                    Function::StartsWith => Value::Bool(text(0).starts_with(text(1))),
                    Function::Contains => Value::Bool(text(0).contains(text(1))),
                    Function::SubstringBefore => Value::Text(
                        text(0)
                            .split_once(text(1))
                            .map(|(before, _)| before.to_string())
                            .unwrap_or_default(),
                    ),
                    Function::SubstringAfter => Value::Text(
                        text(0)
                            .split_once(text(1))
                            .map(|(_, after)| after.to_string())
                            .unwrap_or_default(),
                    ),
                    Function::Translate => Value::Text(translate(text(0), text(1), text(2))),
                    _ => Value::Text(substring(text(0), &numbers)),
                }
            }
        })
    }

    /// The string value of a node.
    fn text(&mut self, place: Place<'_>) -> Result<String, String> {
        let text = match place {
            Place::Attribute(node, index) => node
                .attributes()
                .nth(index)
                .map(|a| a.value().to_string())
                .unwrap_or_default(),
            Place::Node(node) => match node.node_type() {
                NodeType::Element | NodeType::Root => {
                    let mut out = String::new();
                    for below in node.descendants() {
                        self.budget.step()?;
                        if below.is_text() && visible(Place::Node(below)) {
                            out.push_str(below.text().unwrap_or_default());
                        }
                    }
                    out
                }
                NodeType::PI => node
                    .pi()
                    .and_then(|pi| pi.value)
                    .unwrap_or_default()
                    .to_string(),
                _ => node.text().unwrap_or_default().to_string(),
            },
        };
        self.budget.spend(text.len() / 256)?;
        Ok(text)
    }

    fn string(&mut self, value: Value<'_>) -> Result<String, String> {
        Ok(match value {
            Value::Text(text) => text,
            Value::Bool(value) => value.to_string(),
            Value::Number(value) => number_text(value),
            Value::Nodes(nodes) => match nodes.first() {
                Some(node) => self.text(*node)?,
                None => String::new(),
            },
        })
    }

    fn number(&mut self, value: Value<'_>) -> Result<f64, String> {
        Ok(match value {
            Value::Number(number) => number,
            Value::Bool(value) => f64::from(u8::from(value)),
            other => number_of(&self.string(other)?),
        })
    }

    fn boolean(&mut self, value: Value<'_>) -> bool {
        match value {
            Value::Bool(value) => value,
            Value::Number(number) => number != 0.0 && !number.is_nan(),
            Value::Text(text) => !text.is_empty(),
            Value::Nodes(nodes) => !nodes.is_empty(),
        }
    }
}

fn root_of(place: Place<'_>) -> Node<'_, '_> {
    match place {
        Place::Node(node) | Place::Attribute(node, _) => node.document().root(),
    }
}

/// `XmlSpace.Default`: white space between elements is not there, unless the document
/// asks for it.
fn visible(place: Place<'_>) -> bool {
    let Place::Node(node) = place else {
        return true;
    };
    if !node.is_text() {
        return true;
    }
    let blank = node
        .text()
        .unwrap_or_default()
        .bytes()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'));
    !blank
        || node
            .ancestors()
            .skip(1)
            .take(1000)
            .find_map(|n| n.attribute((XML_NAMESPACE, "space")))
            == Some("preserve")
}

fn passes(test: &Test, axis: Axis, place: Place<'_>) -> bool {
    match test {
        Test::Node => true,
        Test::Text => matches!(place, Place::Node(node) if node.is_text()),
        Test::Comment => matches!(place, Place::Node(node) if node.is_comment()),
        Test::Instruction(target) => match place {
            Place::Node(node) => node
                .pi()
                .is_some_and(|pi| target.as_deref().is_none_or(|target| pi.target == target)),
            Place::Attribute(..) => false,
        },
        // The axis's own kind of node: attributes for its axis, elements for the others.
        Test::Any | Test::Name(_) => {
            let principal = match place {
                Place::Attribute(..) => axis == Axis::Attribute,
                Place::Node(node) => node.is_element() && axis != Axis::Attribute,
            };
            principal
                && match test {
                    Test::Name(name) => namespace(place).is_empty() && local_name(place) == *name,
                    _ => true,
                }
        }
    }
}

fn local_name(place: Place<'_>) -> String {
    match place {
        Place::Attribute(node, index) => node
            .attributes()
            .nth(index)
            .map(|a| a.name().to_string())
            .unwrap_or_default(),
        Place::Node(node) if node.is_element() => node.tag_name().name().to_string(),
        Place::Node(node) => node
            .pi()
            .map(|pi| pi.target.to_string())
            .unwrap_or_default(),
    }
}

fn namespace(place: Place<'_>) -> String {
    match place {
        Place::Attribute(node, index) => node
            .attributes()
            .nth(index)
            .and_then(|a| a.namespace())
            .unwrap_or_default()
            .to_string(),
        Place::Node(node) => node.tag_name().namespace().unwrap_or_default().to_string(),
    }
}

/// The name with its prefix, as the document declares one for the namespace.
fn full_name(place: Place<'_>) -> String {
    let local = local_name(place);
    let uri = namespace(place);
    let node = match place {
        Place::Node(node) | Place::Attribute(node, _) => node,
    };
    match node
        .lookup_prefix(&uri)
        .filter(|prefix| !uri.is_empty() && !prefix.is_empty())
    {
        Some(prefix) => format!("{prefix}:{local}"),
        None => local,
    }
}

fn texts(operator: Operator, a: &str, b: &str) -> bool {
    match operator {
        Operator::Equal => a == b,
        Operator::NotEqual => a != b,
        other => numbers(other, number_of(a), number_of(b)),
    }
}

fn numbers(operator: Operator, a: f64, b: f64) -> bool {
    match operator {
        Operator::Less => a < b,
        Operator::LessOrEqual => a <= b,
        Operator::Greater => a > b,
        Operator::GreaterOrEqual => a >= b,
        _ => false,
    }
}

/// A text as a number: digits with an optional sign and point, or not a number.
fn number_of(text: &str) -> f64 {
    let text = text.trim_matches([' ', '\t', '\r', '\n']);
    let digits = text.strip_prefix('-').unwrap_or(text);
    let shaped = !digits.is_empty()
        && digits != "."
        && digits.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    if shaped {
        text.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

fn number_text(value: f64) -> String {
    if value.is_nan() {
        "NaN".into()
    } else if value.is_infinite() {
        if value > 0.0 { "Infinity" } else { "-Infinity" }.into()
    } else if value == 0.0 {
        "0".into()
    } else {
        format!("{value}")
    }
}

fn translate(text: &str, from: &str, to: &str) -> String {
    let to: Vec<char> = to.chars().collect();
    let mut map: std::collections::HashMap<char, Option<char>> = std::collections::HashMap::new();
    for (index, c) in from.chars().enumerate() {
        map.entry(c).or_insert_with(|| to.get(index).copied());
    }
    text.chars()
        .filter_map(|c| match map.get(&c) {
            Some(mapped) => *mapped,
            None => Some(c),
        })
        .collect()
}

fn substring(text: &str, numbers: &[f64]) -> String {
    let round = |n: f64| (n + 0.5).floor();
    let start = round(numbers.first().copied().unwrap_or(f64::NAN));
    let end = numbers
        .get(1)
        .map_or(f64::INFINITY, |length| start + round(*length));
    text.chars()
        .enumerate()
        .filter(|(index, _)| {
            let position = (*index + 1) as f64;
            position >= start && position < end
        })
        .map(|(_, c)| c)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILES: &str = r#"<?xml version="1.0"?>
<!-- a list -->
<files total="2">
  <file id="a"><url>https://h/a</url><size>10</size></file>
  <file id="b"><url>https://h/b</url><size>20</size><note>x <b>y</b> z</note></file>
  <?target data?>
</files>"#;

    fn select(path: &str) -> String {
        select_single_node(FILES, path)
            .unwrap_or_else(|e| panic!("{path}: {e}"))
            .unwrap_or_else(|| "(none)".into())
    }

    #[test]
    fn paths_and_positions() {
        assert_eq!(select("/files/file[1]/url"), "https://h/a");
        assert_eq!(select("/files/file[2]/url"), "https://h/b");
        assert_eq!(
            select("/files/file/url"),
            "https://h/a",
            "the first of several"
        );
        assert_eq!(select("//url"), "https://h/a");
        assert_eq!(select("//file[last()]/url"), "https://h/b");
        assert_eq!(select("//file[position()=2]/size"), "20");
        assert_eq!(select("(//url)[2]"), "https://h/b");
        assert_eq!(select("files/file/url"), "https://h/a");
        assert_eq!(select("/files/missing"), "(none)");
        assert_eq!(select("/files/@total"), "2");
        assert_eq!(select("//file/@id"), "a");
        assert_eq!(select("//*[@id='b']/url"), "https://h/b");
        assert_eq!(select("//file[@id='b']//b"), "y");
        assert_eq!(select("//b/../text()"), "x ");
        assert_eq!(select("/files/file[1]/url/text()"), "https://h/a");
        assert_eq!(select("//comment()"), " a list ");
        assert_eq!(select("//processing-instruction()"), "data");
        assert_eq!(select("//processing-instruction('target')"), "data");
        assert_eq!(select("//processing-instruction('other')"), "(none)");
    }

    /// An element's value is the text under it; white space between elements is not text.
    #[test]
    fn values_of_elements() {
        assert_eq!(select("//note"), "x y z");
        assert_eq!(select("/files/file[1]"), "https://h/a10");
        assert_eq!(select("/files"), "https://h/a10https://h/b20x y z");
        assert_eq!(
            select_single_node("<a xml:space=\"preserve\"> <b>x</b> </a>", "/a")
                .unwrap()
                .unwrap(),
            " x "
        );
        assert_eq!(
            select_single_node("<a><![CDATA[<x>&]]>y&amp;z</a>", "/a")
                .unwrap()
                .unwrap(),
            "<x>&y&z"
        );
        assert_eq!(
            select_single_node("\u{feff}<a/>", "/a").unwrap().unwrap(),
            ""
        );
    }

    #[test]
    fn axes() {
        assert_eq!(select("//b/ancestor::file/@id"), "b");
        assert_eq!(
            select("//size[.='20']/preceding-sibling::url"),
            "https://h/b"
        );
        assert_eq!(select("//url/following-sibling::size"), "10");
        assert_eq!(select("//file[2]/preceding::url"), "https://h/a");
        assert_eq!(select("//file[1]/following::url"), "https://h/b");
        assert_eq!(select("/files/descendant::b"), "y");
        assert_eq!(select("//b/self::b"), "y");
        assert_eq!(select("//b/parent::note/parent::file/attribute::id"), "b");
        assert_eq!(select("//@id/parent::file/url"), "https://h/a");
        // Nearest first on the axes that look back.
        assert_eq!(select("//b/ancestor::*[1]"), "x y z");
        assert_eq!(select("//b/ancestor-or-self::*[2]"), "x y z");
    }

    #[test]
    fn operators_and_functions() {
        assert_eq!(select("//file[size>15]/url"), "https://h/b");
        assert_eq!(select("//file[size<=10]/url"), "https://h/a");
        assert_eq!(select("//file[size!=10]/@id"), "b");
        assert_eq!(select("//file[size*2=40 and @id]/@id"), "b");
        assert_eq!(select("//file[size div 2=5 or false()]/@id"), "a");
        assert_eq!(select("//file[size mod 20=0]/@id"), "b");
        assert_eq!(select("//file[contains(url,'/b')]/@id"), "b");
        assert_eq!(select("//file[starts-with(url,'https')]/@id"), "a");
        assert_eq!(select("//file[not(note)]/@id"), "a");
        assert_eq!(select("//file[count(*)=3]/@id"), "b");
        assert_eq!(select("//*[local-name()='note']"), "x y z");
        assert_eq!(select("//*[name()='note']"), "x y z");
        assert_eq!(
            select("//file[normalize-space(url)='https://h/b']/@id"),
            "b"
        );
        assert_eq!(select("//file[substring-after(url,'h/')='b']/@id"), "b");
        assert_eq!(
            select("//file[substring-before(url,'://')='https']/@id"),
            "a"
        );
        assert_eq!(select("//file[substring(url,11,1)='b']/@id"), "b");
        assert_eq!(select("//file[string-length(url)=11]/@id"), "a");
        assert_eq!(select("//file[translate(@id,'ab','BA')='A']/@id"), "b");
        assert_eq!(select("//file[concat(@id,'-',size)='b-20']/@id"), "b");
        assert_eq!(select("//files[sum(file/size)=30]/@total"), "2");
        assert_eq!(select("//file[number(size)=20]/@id"), "b");
        assert_eq!(select("//file[round(size div 3)=3]/@id"), "a");
        assert_eq!(select("//file[-size=-20]/@id"), "b");
        assert_eq!(select("//missing|//size"), "10");
        assert_eq!(select("//file[size=//file[2]/size]/@id"), "b");
        assert_eq!(select("//file['10'=size]/@id"), "a");
        // `div` and `*` as names where a name is due.
        assert_eq!(
            select_single_node("<a><div>x</div></a>", "/a/div")
                .unwrap()
                .unwrap(),
            "x"
        );
        assert_eq!(
            select_single_node("<a><and>x</and></a>", "//and")
                .unwrap()
                .unwrap(),
            "x"
        );
    }

    /// No namespaces are declared for a path, in the original either.
    #[test]
    fn an_element_in_a_namespace_is_reached_by_its_local_name() {
        let xml = r#"<r xmlns="urn:x" xmlns:p="urn:y"><url>u</url><p:id>1</p:id></r>"#;
        assert_eq!(select_single_node(xml, "/r/url").unwrap(), None);
        assert_eq!(
            select_single_node(xml, "//*[local-name()='url']")
                .unwrap()
                .unwrap(),
            "u"
        );
        assert_eq!(
            select_single_node(xml, "//*[name()='p:id']")
                .unwrap()
                .unwrap(),
            "1"
        );
        assert_eq!(
            select_single_node(xml, "//*[namespace-uri()='urn:y']")
                .unwrap()
                .unwrap(),
            "1"
        );
        assert!(select_single_node(xml, "//p:id").is_err());
    }

    #[test]
    fn what_is_not_supported_says_so() {
        for bad in [
            "count(//file)",
            "'text'",
            "1",
            "//file[",
            "//file]",
            "//",
            "/files/",
            "//file[@id=]",
            "id('a')",
            "lang('en')",
            "$x",
            "namespace::x",
            "nowhere::x",
            "//x:y",
            "//file[unknown()]",
            "//file[contains(url)]",
            "//file 'x'",
            "//file[1.2.3]",
            "'open",
            "//a#b",
            "",
        ] {
            assert!(select_single_node(FILES, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn what_is_not_xml_says_so() {
        for bad in ["", "plain", "{\"a\":1}", "<a>", "<a></b>", "<a>&nbsp;</a>"] {
            assert!(select_single_node(bad, "/a").is_err(), "{bad}");
        }
        let dtd = r#"<!DOCTYPE a [<!ENTITY x "y">]><a>&x;</a>"#;
        let error = select_single_node(dtd, "/a").unwrap_err();
        assert!(error.contains("DTD"), "{error}");
    }

    #[test]
    fn a_doctype_without_an_internal_subset_is_passed_over() {
        for doctype in [
            r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "http://x/y.dtd">"#,
            "<!DOCTYPE html>",
            "<!DOCTYPE html SYSTEM 'a[b].dtd'>",
        ] {
            let document = format!("{doctype}<html><body>x</body></html>");
            assert_eq!(
                select_single_node(&document, "//body").unwrap().as_deref(),
                Some("x"),
                "{doctype}"
            );
        }
        for doctype in [
            r#"<!DOCTYPE a [<!ENTITY q "z">]>"#,
            r#"<!DOCTYPE a SYSTEM "x" [<!ENTITY q "z">]>"#,
            r#"<!DOCTYPE a><!DOCTYPE a [<!ENTITY q "z">]>"#,
            r#"<!-- <!DOCTYPE a> --><!DOCTYPE a [<!ENTITY q "z">]>"#,
        ] {
            assert!(
                select_single_node(&format!("{doctype}<a>&q;</a>"), "/a").is_err(),
                "{doctype}"
            );
        }
    }

    #[test]
    fn hostile_documents_and_paths_end() {
        let started = std::time::Instant::now();
        // Entities cannot multiply: there is no DTD to declare them.
        let bomb = "<!DOCTYPE l [<!ENTITY a \"aaaa\"><!ENTITY b \"&a;&a;&a;&a;\">]><l>&b;</l>";
        assert!(select_single_node(bomb, "/l").is_err());
        let wide = format!("<r>{}</r>", "<i>x</i>".repeat(20_000));
        assert!(select_single_node(&wide, "//i[count(//i[count(//i)>1])>1]").is_err());
        assert!(select_single_node(&wide, "//i[//i=//i]/following::i/preceding::i").is_err());
        let deep = |n: usize| format!("{}x{}", "<d a='>'>".repeat(n), "</d>".repeat(n));
        assert_eq!(
            select_single_node(&deep(MAX_ELEMENT_DEPTH), "//d[not(d)]")
                .unwrap()
                .unwrap(),
            "x"
        );
        assert!(select_single_node(&deep(MAX_ELEMENT_DEPTH + 1), "//d").is_err());
        assert!(select_single_node(&"<d>".repeat(1_500_000), "//d").is_err());
        let empty = format!(
            "<r>{}</r>",
            "<!-- <d> --><d/><![CDATA[<d>]]><?d <d>?>".repeat(2000)
        );
        assert!(select_single_node(&empty, "/r/d").unwrap().is_some());
        let wide: String = (0..200_000).map(|i| format!(" a{i}=''")).collect();
        assert!(select_single_node(&format!("<r{wide}/>"), "/r").is_err());
        let names: String = (0..2000).map(|i| format!(" xmlns:a{i}='u'")).collect();
        assert!(select_single_node(&format!("<r{names}/>"), "/r").is_err());
        assert!(check(&"(".repeat(100_000)).is_err());
        assert!(check(&format!("a{}", "[a".repeat(100_000))).is_err());
        assert!(check(&format!("a{}", "+a".repeat(100_000))).is_err());
        assert!(check(&format!("{}a", "-".repeat(100_000))).is_ok());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(60),
            "{:?}",
            started.elapsed()
        );
    }
}
