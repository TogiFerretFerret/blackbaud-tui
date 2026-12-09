use crate::error::{Error, Result};
use crate::util::{needs_quoting, validate_key, write_escaped_cell, write_escaped_scalar};
use indexmap::{IndexMap, IndexSet};
use serde::ser::{self, Serialize};

pub fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    let mut serializer = Serializer::new();
    value.serialize(&mut serializer)?;
    Ok(serializer.into_string())
}

pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>> {
    Ok(to_string(value)?.into_bytes())
}

/// Internal lightweight value captured during structural analysis (tabular vs dashed, dot vs block).
#[derive(Debug, Clone)]
enum Node {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Str(String),
    Array(Vec<Node>),
    Object(IndexMap<String, Node>),
}

impl Node {
    #[inline]
    fn is_scalar(&self) -> bool {
        matches!(
            self,
            Node::Null
                | Node::Bool(_)
                | Node::Int(_)
                | Node::UInt(_)
                | Node::Float(_)
                | Node::Str(_)
        )
    }

    fn write_primitive(&self, out: &mut String, force_quote: bool) -> Result<()> {
        match self {
            Node::Null => out.push('_'),
            Node::Bool(true) => out.push('T'),
            Node::Bool(false) => out.push('F'),
            Node::Int(i) => {
                let mut buf = itoa::Buffer::new();
                out.push_str(buf.format(*i));
            }
            Node::UInt(u) => {
                let mut buf = itoa::Buffer::new();
                out.push_str(buf.format(*u));
            }
            Node::Float(f) => {
                if !f.is_finite() {
                    return Err(Error::custom_msg(format!(
                        "Unsupported number: {}. NaN and Infinity not representable.",
                        f
                    )));
                }
                if *f == 0.0 {
                    out.push('0');
                } else {
                    let mut buf = ryu::Buffer::new();
                    let s = buf.format(*f);
                    out.push_str(s.strip_suffix(".0").unwrap_or(s));
                }
            }
            Node::Str(s) => {
                if force_quote || needs_quoting(s) {
                    write_escaped_scalar(out, s);
                } else {
                    out.push_str(s);
                }
            }
            _ => return Err(Error::custom_msg("Expected scalar primitive")),
        }
        Ok(())
    }

    fn write_cell(&self, out: &mut String) -> Result<()> {
        match self {
            Node::Null => out.push('_'),
            Node::Bool(true) => out.push('T'),
            Node::Bool(false) => out.push('F'),
            Node::Int(i) => {
                let mut buf = itoa::Buffer::new();
                out.push_str(buf.format(*i));
            }
            Node::UInt(u) => {
                let mut buf = itoa::Buffer::new();
                out.push_str(buf.format(*u));
            }
            Node::Float(f) => {
                if !f.is_finite() {
                    return Err(Error::custom_msg(format!(
                        "Unsupported number: {}. NaN and Infinity not representable.",
                        f
                    )));
                }
                if *f == 0.0 {
                    out.push('0');
                } else {
                    let mut buf = ryu::Buffer::new();
                    let s = buf.format(*f);
                    out.push_str(s.strip_suffix(".0").unwrap_or(s));
                }
            }
            Node::Str(s) => {
                if needs_quoting(s) {
                    write_escaped_cell(out, s);
                } else {
                    out.push_str(s);
                }
            }
            _ => return Err(Error::custom_msg("Expected scalar cell value")),
        }
        Ok(())
    }
}

pub struct Serializer {
    out: String,
}

impl Serializer {
    pub fn new() -> Self {
        Self {
            out: String::with_capacity(256),
        }
    }

    pub fn into_string(self) -> String {
        self.out
    }
}

impl Default for Serializer {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn push_indent(out: &mut String, indent: usize) {
    for _ in 0..indent {
        out.push_str("  ");
    }
}

#[inline]
fn push_usize(out: &mut String, val: usize) {
    let mut buf = itoa::Buffer::new();
    out.push_str(buf.format(val));
}

fn is_tabular_array(arr: &[Node]) -> bool {
    if arr.is_empty() {
        return false;
    }
    let first_obj = match &arr[0] {
        Node::Object(o) if !o.is_empty() => o,
        _ => return false,
    };
    let mut first_keys: Vec<&str> = first_obj.keys().map(|k| k.as_str()).collect();
    first_keys.sort_unstable();

    arr.iter().all(|item| match item {
        Node::Object(obj) => {
            if obj.len() != first_keys.len() {
                return false;
            }
            if !obj.values().all(|v| v.is_scalar()) {
                return false;
            }
            let mut keys: Vec<&str> = obj.keys().map(|k| k.as_str()).collect();
            keys.sort_unstable();
            keys == first_keys
        }
        _ => false,
    })
}

fn emit_root(node: &Node, out: &mut String) -> Result<()> {
    match node {
        Node::Null | Node::Bool(_) | Node::Int(_) | Node::UInt(_) | Node::Float(_) => {
            node.write_primitive(out, false)
        }
        Node::Str(_) => node.write_primitive(out, true),
        Node::Array(arr) => emit_array_value("", arr, out, 0),
        Node::Object(obj) => {
            if obj.is_empty() {
                out.push_str("{}");
                return Ok(());
            }
            let mut first = true;
            for (k, v) in obj {
                validate_key(k)?;
                if !first {
                    out.push('\n');
                }
                first = false;
                emit_property(k, v, out, 0)?;
            }
            Ok(())
        }
    }
}

fn emit_property(path: &str, val: &Node, out: &mut String, indent: usize) -> Result<()> {
    if val.is_scalar() {
        push_indent(out, indent);
        out.push_str(path);
        out.push(':');
        return val.write_primitive(out, matches!(val, Node::Str(s) if s == "{}"));
    }

    if let Node::Array(arr) = val {
        return emit_array_value(path, arr, out, indent);
    }

    if let Node::Object(obj) = val {
        if obj.is_empty() {
            push_indent(out, indent);
            out.push_str(path);
            out.push_str(":{}");
            return Ok(());
        }

        if indent == 0 {
            let mut dot_buf = String::new();
            let mut first = true;
            for (k, v) in obj {
                validate_key(k)?;
                if !first {
                    dot_buf.push('\n');
                }
                first = false;
                let sub_path = format!("{}.{}", path, k);
                emit_property(&sub_path, v, &mut dot_buf, 0)?;
            }

            let mut block_buf = String::new();
            block_buf.push_str(path);
            block_buf.push(':');
            for (k, v) in obj {
                validate_key(k)?;
                block_buf.push('\n');
                emit_property(k, v, &mut block_buf, 1)?;
            }

            if dot_buf.len() <= block_buf.len() {
                out.push_str(&dot_buf);
            } else {
                out.push_str(&block_buf);
            }
        } else {
            push_indent(out, indent);
            out.push_str(path);
            out.push(':');
            for (k, v) in obj {
                validate_key(k)?;
                out.push('\n');
                emit_property(k, v, out, indent + 1)?;
            }
        }
    }
    Ok(())
}

fn emit_array_value(path: &str, arr: &[Node], out: &mut String, indent: usize) -> Result<()> {
    push_indent(out, indent);
    out.push_str(path);
    out.push('[');
    push_usize(out, arr.len());
    out.push_str("]:");

    if arr.is_empty() {
        return Ok(());
    }

    // Flat scalar array
    if arr.iter().all(|v| v.is_scalar()) {
        for (i, v) in arr.iter().enumerate() {
            if i > 0 {
                out.push('\t');
            }
            v.write_cell(out)?;
        }
        return Ok(());
    }

    // Tabular array
    if is_tabular_array(arr) {
        if let Node::Object(first_obj) = &arr[0] {
            let fields: Vec<&String> = first_obj.keys().collect();
            for (i, f) in fields.iter().enumerate() {
                validate_key(f)?;
                if i > 0 {
                    out.push('\t');
                }
                out.push_str(f);
            }
            for row in arr {
                if let Node::Object(obj) = row {
                    out.push('\n');
                    push_indent(out, indent + 1);
                    for (i, f) in fields.iter().enumerate() {
                        if i > 0 {
                            out.push('\t');
                        }
                        obj[*f].write_cell(out)?;
                    }
                }
            }
            return Ok(());
        }
    }

    // Semi-tabular vs dashed-list comparison
    let objects: Option<Vec<&IndexMap<String, Node>>> = arr
        .iter()
        .map(|item| match item {
            Node::Object(o) => Some(o),
            _ => None,
        })
        .collect();

    if let Some(objs) = objects {
        if objs.len() >= 2 && objs.iter().all(|o| o.values().all(|v| v.is_scalar())) {
            let shared_keys: Vec<&String> = objs[0]
                .keys()
                .filter(|k| objs.iter().all(|o| o.contains_key(*k)))
                .collect();

            if !shared_keys.is_empty() {
                for k in &shared_keys {
                    validate_key(k)?;
                }
                let shared_set: IndexSet<&String> = shared_keys.iter().copied().collect();

                let mut semi_buf = String::new();
                for (i, k) in shared_keys.iter().enumerate() {
                    if i > 0 {
                        semi_buf.push('\t');
                    }
                    semi_buf.push_str(k);
                }
                semi_buf.push_str("\t~");

                for obj in &objs {
                    semi_buf.push('\n');
                    push_indent(&mut semi_buf, indent + 1);
                    let mut first_cell = true;
                    for k in &shared_keys {
                        if !first_cell {
                            semi_buf.push('\t');
                        }
                        first_cell = false;
                        obj[*k].write_cell(&mut semi_buf)?;
                    }
                    for (k, v) in *obj {
                        if !shared_set.contains(k) {
                            validate_key(k)?;
                            semi_buf.push('\t');
                            semi_buf.push_str(k);
                            semi_buf.push(':');
                            v.write_cell(&mut semi_buf)?;
                        }
                    }
                }

                let mut dashed_buf = String::new();
                for item in arr {
                    dashed_buf.push('\n');
                    emit_list_item(item, &mut dashed_buf, indent + 1)?;
                }

                if semi_buf.len() < dashed_buf.len() {
                    out.push_str(&semi_buf);
                } else {
                    out.push_str(&dashed_buf);
                }
                return Ok(());
            }
        }
    }

    // Non-uniform / mixed array
    for item in arr {
        out.push('\n');
        emit_list_item(item, out, indent + 1)?;
    }
    Ok(())
}

fn emit_list_item(item: &Node, out: &mut String, indent: usize) -> Result<()> {
    push_indent(out, indent);
    out.push_str("- ");

    if item.is_scalar() {
        // A bare list item can be interpreted as an object or an array header.
        return item.write_primitive(out, matches!(item, Node::Str(s) if s == "{}" || s.contains(':')));
    }

    if let Node::Array(arr) = item {
        let mut sub_buf = String::new();
        emit_array_value("", arr, &mut sub_buf, 0)?;
        let mut lines = sub_buf.split('\n');
        if let Some(first) = lines.next() {
            out.push_str(first);
        }
        for line in lines {
            out.push('\n');
            push_indent(out, indent + 1);
            out.push_str(line);
        }
        return Ok(());
    }

    if let Node::Object(obj) = item {
        if obj.is_empty() {
            out.push_str("{}");
            return Ok(());
        }

        let mut iter = obj.iter();
        let (first_key, first_val) = iter.next().unwrap();
        validate_key(first_key)?;

        if first_val.is_scalar() {
            out.push_str(first_key);
            out.push(':');
            first_val.write_primitive(out, matches!(first_val, Node::Str(s) if s == "{}"))?;
        } else if let Node::Array(arr) = first_val {
            let mut sub_buf = String::new();
            emit_array_value(first_key, arr, &mut sub_buf, 0)?;
            let mut lines = sub_buf.split('\n');
            if let Some(first) = lines.next() {
                out.push_str(first);
            }
            for line in lines {
                out.push('\n');
                push_indent(out, indent + 1);
                out.push_str(line);
            }
        } else if let Node::Object(sub_obj) = first_val {
            if sub_obj.is_empty() {
                out.push_str(first_key);
                out.push_str(":{}");
            } else {
                out.push_str(first_key);
                out.push(':');
                for (k, v) in sub_obj {
                    validate_key(k)?;
                    out.push('\n');
                    emit_property(k, v, out, indent + 2)?;
                }
            }
        }

        for (k, v) in iter {
            validate_key(k)?;
            out.push('\n');
            emit_property(k, v, out, indent + 1)?;
        }
    }

    Ok(())
}

// ============================================================================
// Serde Serializer Implementation
// ============================================================================

impl<'a> ser::Serializer for &'a mut Serializer {
    type Ok = ();
    type Error = Error;

    type SerializeSeq = CompoundEmitter<'a>;
    type SerializeTuple = CompoundEmitter<'a>;
    type SerializeTupleStruct = CompoundEmitter<'a>;
    type SerializeTupleVariant = VariantEmitter<'a>;
    type SerializeMap = MapEmitter<'a>;
    type SerializeStruct = MapEmitter<'a>;
    type SerializeStructVariant = StructVariantEmitter<'a>;

    #[inline]
    fn serialize_bool(self, v: bool) -> Result<()> {
        self.out.push(if v { 'T' } else { 'F' });
        Ok(())
    }

    #[inline]
    fn serialize_i8(self, v: i8) -> Result<()> {
        self.serialize_i64(v as i64)
    }

    #[inline]
    fn serialize_i16(self, v: i16) -> Result<()> {
        self.serialize_i64(v as i64)
    }

    #[inline]
    fn serialize_i32(self, v: i32) -> Result<()> {
        self.serialize_i64(v as i64)
    }

    #[inline]
    fn serialize_i64(self, v: i64) -> Result<()> {
        let mut buf = itoa::Buffer::new();
        self.out.push_str(buf.format(v));
        Ok(())
    }

    #[inline]
    fn serialize_u8(self, v: u8) -> Result<()> {
        self.serialize_u64(v as u64)
    }

    #[inline]
    fn serialize_u16(self, v: u16) -> Result<()> {
        self.serialize_u64(v as u64)
    }

    #[inline]
    fn serialize_u32(self, v: u32) -> Result<()> {
        self.serialize_u64(v as u64)
    }

    #[inline]
    fn serialize_u64(self, v: u64) -> Result<()> {
        let mut buf = itoa::Buffer::new();
        self.out.push_str(buf.format(v));
        Ok(())
    }

    #[inline]
    fn serialize_f32(self, v: f32) -> Result<()> {
        self.serialize_f64(v as f64)
    }

    #[inline]
    fn serialize_f64(self, v: f64) -> Result<()> {
        Node::Float(v).write_primitive(&mut self.out, false)
    }

    #[inline]
    fn serialize_char(self, v: char) -> Result<()> {
        let mut buf = [0u8; 4];
        self.serialize_str(v.encode_utf8(&mut buf))
    }

    #[inline]
    fn serialize_str(self, v: &str) -> Result<()> {
        // Root strings are always quoted per LEAN spec
        write_escaped_scalar(&mut self.out, v);
        Ok(())
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<()> {
        use ser::SerializeSeq;
        let mut seq = self.serialize_seq(Some(v.len()))?;
        for &b in v {
            seq.serialize_element(&b)?;
        }
        seq.end()
    }

    #[inline]
    fn serialize_none(self) -> Result<()> {
        self.out.push('_');
        Ok(())
    }

    #[inline]
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<()> {
        value.serialize(self)
    }

    #[inline]
    fn serialize_unit(self) -> Result<()> {
        self.out.push('_');
        Ok(())
    }

    #[inline]
    fn serialize_unit_struct(self, _name: &'static str) -> Result<()> {
        self.out.push('_');
        Ok(())
    }

    #[inline]
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<()> {
        self.serialize_str(variant)
    }

    #[inline]
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<()> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<()> {
        validate_key(variant)?;
        let mut map = IndexMap::with_capacity(1);
        map.insert(variant.to_string(), value.serialize(NodeSerializer)?);
        emit_root(&Node::Object(map), &mut self.out)
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq> {
        Ok(CompoundEmitter {
            ser: self,
            items: Vec::with_capacity(len.unwrap_or(0)),
        })
    }

    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleStruct> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant> {
        validate_key(variant)?;
        Ok(VariantEmitter {
            ser: self,
            variant: variant.to_string(),
            items: Vec::with_capacity(len),
        })
    }

    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap> {
        Ok(MapEmitter {
            ser: self,
            map: IndexMap::with_capacity(len.unwrap_or(0)),
            next_key: None,
        })
    }

    fn serialize_struct(self, _name: &'static str, len: usize) -> Result<Self::SerializeStruct> {
        self.serialize_map(Some(len))
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant> {
        validate_key(variant)?;
        Ok(StructVariantEmitter {
            ser: self,
            variant: variant.to_string(),
            map: IndexMap::with_capacity(len),
        })
    }
}

pub struct CompoundEmitter<'a> {
    ser: &'a mut Serializer,
    items: Vec<Node>,
}

impl<'a> ser::SerializeSeq for CompoundEmitter<'a> {
    type Ok = ();
    type Error = Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.items.push(value.serialize(NodeSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<()> {
        emit_root(&Node::Array(self.items), &mut self.ser.out)
    }
}

impl<'a> ser::SerializeTuple for CompoundEmitter<'a> {
    type Ok = ();
    type Error = Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        ser::SerializeSeq::serialize_element(self, value)
    }

    fn end(self) -> Result<()> {
        ser::SerializeSeq::end(self)
    }
}

impl<'a> ser::SerializeTupleStruct for CompoundEmitter<'a> {
    type Ok = ();
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        ser::SerializeSeq::serialize_element(self, value)
    }

    fn end(self) -> Result<()> {
        ser::SerializeSeq::end(self)
    }
}

pub struct VariantEmitter<'a> {
    ser: &'a mut Serializer,
    variant: String,
    items: Vec<Node>,
}

impl<'a> ser::SerializeTupleVariant for VariantEmitter<'a> {
    type Ok = ();
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.items.push(value.serialize(NodeSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<()> {
        let mut map = IndexMap::with_capacity(1);
        map.insert(self.variant, Node::Array(self.items));
        emit_root(&Node::Object(map), &mut self.ser.out)
    }
}

pub struct MapEmitter<'a> {
    ser: &'a mut Serializer,
    map: IndexMap<String, Node>,
    next_key: Option<String>,
}

impl<'a> ser::SerializeMap for MapEmitter<'a> {
    type Ok = ();
    type Error = Error;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<()> {
        let k_node = key.serialize(NodeSerializer)?;
        let k = match k_node {
            Node::Str(s) => s,
            Node::Int(i) => i.to_string(),
            Node::UInt(u) => u.to_string(),
            _ => return Err(Error::custom_msg("Map keys must be strings or integers")),
        };
        validate_key(&k)?;
        self.next_key = Some(k);
        Ok(())
    }

    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        let k = self
            .next_key
            .take()
            .ok_or_else(|| Error::custom_msg("serialize_value called before serialize_key"))?;
        self.map.insert(k, value.serialize(NodeSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<()> {
        emit_root(&Node::Object(self.map), &mut self.ser.out)
    }
}

impl<'a> ser::SerializeStruct for MapEmitter<'a> {
    type Ok = ();
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        validate_key(key)?;
        self.map
            .insert(key.to_string(), value.serialize(NodeSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<()> {
        emit_root(&Node::Object(self.map), &mut self.ser.out)
    }
}

pub struct StructVariantEmitter<'a> {
    ser: &'a mut Serializer,
    variant: String,
    map: IndexMap<String, Node>,
}

impl<'a> ser::SerializeStructVariant for StructVariantEmitter<'a> {
    type Ok = ();
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        validate_key(key)?;
        self.map
            .insert(key.to_string(), value.serialize(NodeSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<()> {
        let mut outer = IndexMap::with_capacity(1);
        outer.insert(self.variant, Node::Object(self.map));
        emit_root(&Node::Object(outer), &mut self.ser.out)
    }
}

// ============================================================================
// Nested NodeSerializer
// ============================================================================

struct NodeSerializer;

impl ser::Serializer for NodeSerializer {
    type Ok = Node;
    type Error = Error;

    type SerializeSeq = NodeSeqSerializer;
    type SerializeTuple = NodeSeqSerializer;
    type SerializeTupleStruct = NodeSeqSerializer;
    type SerializeTupleVariant = NodeTupleVariantSerializer;
    type SerializeMap = NodeMapSerializer;
    type SerializeStruct = NodeMapSerializer;
    type SerializeStructVariant = NodeStructVariantSerializer;

    #[inline]
    fn serialize_bool(self, v: bool) -> Result<Node> {
        Ok(Node::Bool(v))
    }
    #[inline]
    fn serialize_i8(self, v: i8) -> Result<Node> {
        Ok(Node::Int(v as i64))
    }
    #[inline]
    fn serialize_i16(self, v: i16) -> Result<Node> {
        Ok(Node::Int(v as i64))
    }
    #[inline]
    fn serialize_i32(self, v: i32) -> Result<Node> {
        Ok(Node::Int(v as i64))
    }
    #[inline]
    fn serialize_i64(self, v: i64) -> Result<Node> {
        Ok(Node::Int(v))
    }
    #[inline]
    fn serialize_u8(self, v: u8) -> Result<Node> {
        Ok(Node::UInt(v as u64))
    }
    #[inline]
    fn serialize_u16(self, v: u16) -> Result<Node> {
        Ok(Node::UInt(v as u64))
    }
    #[inline]
    fn serialize_u32(self, v: u32) -> Result<Node> {
        Ok(Node::UInt(v as u64))
    }
    #[inline]
    fn serialize_u64(self, v: u64) -> Result<Node> {
        Ok(Node::UInt(v))
    }
    #[inline]
    fn serialize_f32(self, v: f32) -> Result<Node> {
        Ok(Node::Float(v as f64))
    }
    #[inline]
    fn serialize_f64(self, v: f64) -> Result<Node> {
        Ok(Node::Float(v))
    }
    #[inline]
    fn serialize_char(self, v: char) -> Result<Node> {
        Ok(Node::Str(v.to_string()))
    }
    #[inline]
    fn serialize_str(self, v: &str) -> Result<Node> {
        Ok(Node::Str(v.to_owned()))
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<Node> {
        Ok(Node::Array(v.iter().map(|&b| Node::UInt(b as u64)).collect()))
    }
    #[inline]
    fn serialize_none(self) -> Result<Node> {
        Ok(Node::Null)
    }
    #[inline]
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<Node> {
        value.serialize(self)
    }
    #[inline]
    fn serialize_unit(self) -> Result<Node> {
        Ok(Node::Null)
    }
    #[inline]
    fn serialize_unit_struct(self, _name: &'static str) -> Result<Node> {
        Ok(Node::Null)
    }
    #[inline]
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<Node> {
        Ok(Node::Str(variant.to_owned()))
    }
    #[inline]
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<Node> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Node> {
        validate_key(variant)?;
        let mut map = IndexMap::with_capacity(1);
        map.insert(variant.to_string(), value.serialize(NodeSerializer)?);
        Ok(Node::Object(map))
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq> {
        Ok(NodeSeqSerializer(Vec::with_capacity(len.unwrap_or(0))))
    }
    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple> {
        Ok(NodeSeqSerializer(Vec::with_capacity(len)))
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleStruct> {
        Ok(NodeSeqSerializer(Vec::with_capacity(len)))
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant> {
        validate_key(variant)?;
        Ok(NodeTupleVariantSerializer {
            variant: variant.to_string(),
            items: Vec::with_capacity(len),
        })
    }
    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap> {
        Ok(NodeMapSerializer {
            map: IndexMap::with_capacity(len.unwrap_or(0)),
            next_key: None,
        })
    }
    fn serialize_struct(self, _name: &'static str, len: usize) -> Result<Self::SerializeStruct> {
        Ok(NodeMapSerializer {
            map: IndexMap::with_capacity(len),
            next_key: None,
        })
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant> {
        validate_key(variant)?;
        Ok(NodeStructVariantSerializer {
            variant: variant.to_string(),
            map: IndexMap::with_capacity(len),
        })
    }
}

struct NodeSeqSerializer(Vec<Node>);

impl ser::SerializeSeq for NodeSeqSerializer {
    type Ok = Node;
    type Error = Error;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.0.push(value.serialize(NodeSerializer)?);
        Ok(())
    }
    fn end(self) -> Result<Node> {
        Ok(Node::Array(self.0))
    }
}
impl ser::SerializeTuple for NodeSeqSerializer {
    type Ok = Node;
    type Error = Error;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.0.push(value.serialize(NodeSerializer)?);
        Ok(())
    }
    fn end(self) -> Result<Node> {
        Ok(Node::Array(self.0))
    }
}
impl ser::SerializeTupleStruct for NodeSeqSerializer {
    type Ok = Node;
    type Error = Error;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.0.push(value.serialize(NodeSerializer)?);
        Ok(())
    }
    fn end(self) -> Result<Node> {
        Ok(Node::Array(self.0))
    }
}

struct NodeTupleVariantSerializer {
    variant: String,
    items: Vec<Node>,
}
impl ser::SerializeTupleVariant for NodeTupleVariantSerializer {
    type Ok = Node;
    type Error = Error;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.items.push(value.serialize(NodeSerializer)?);
        Ok(())
    }
    fn end(self) -> Result<Node> {
        let mut map = IndexMap::with_capacity(1);
        map.insert(self.variant, Node::Array(self.items));
        Ok(Node::Object(map))
    }
}

struct NodeMapSerializer {
    map: IndexMap<String, Node>,
    next_key: Option<String>,
}
impl ser::SerializeMap for NodeMapSerializer {
    type Ok = Node;
    type Error = Error;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<()> {
        let k = match key.serialize(NodeSerializer)? {
            Node::Str(s) => s,
            Node::Int(i) => i.to_string(),
            Node::UInt(u) => u.to_string(),
            _ => return Err(Error::custom_msg("Map keys must be strings")),
        };
        validate_key(&k)?;
        self.next_key = Some(k);
        Ok(())
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        let k = self.next_key.take().unwrap();
        self.map.insert(k, value.serialize(NodeSerializer)?);
        Ok(())
    }
    fn end(self) -> Result<Node> {
        Ok(Node::Object(self.map))
    }
}
impl ser::SerializeStruct for NodeMapSerializer {
    type Ok = Node;
    type Error = Error;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        validate_key(key)?;
        self.map
            .insert(key.to_string(), value.serialize(NodeSerializer)?);
        Ok(())
    }
    fn end(self) -> Result<Node> {
        Ok(Node::Object(self.map))
    }
}

struct NodeStructVariantSerializer {
    variant: String,
    map: IndexMap<String, Node>,
}
impl ser::SerializeStructVariant for NodeStructVariantSerializer {
    type Ok = Node;
    type Error = Error;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        validate_key(key)?;
        self.map
            .insert(key.to_string(), value.serialize(NodeSerializer)?);
        Ok(())
    }
    fn end(self) -> Result<Node> {
        let mut outer = IndexMap::with_capacity(1);
        outer.insert(self.variant, Node::Object(self.map));
        Ok(Node::Object(outer))
    }
}
