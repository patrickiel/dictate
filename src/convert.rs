//! Converts the published fp32 encoder to INT8 on this computer.
//!
//! Every MatMul with a constant weight becomes DynamicQuantizeLinear +
//! MatMulInteger with symmetric per-column INT8 weights, like ONNX Runtime's
//! `quantize_dynamic`. Everything else is copied. This only handles what the
//! pinned original contains, and the output is pinned too.
//!
//! Older versions left the weights of the convolutions as they were. Converting
//! their output again gives the same files as converting the original.
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

// ONNX protobuf field numbers (onnx/onnx.proto).
const MODEL_GRAPH: u32 = 7;
const GRAPH_NODE: u32 = 1;
const GRAPH_INITIALIZER: u32 = 5;
const NODE_INPUT: u32 = 1;
const NODE_OUTPUT: u32 = 2;
const NODE_NAME: u32 = 3;
const NODE_OP_TYPE: u32 = 4;
const NODE_ATTRIBUTE: u32 = 5;
const TENSOR_DIMS: u32 = 1;
const TENSOR_DATA_TYPE: u32 = 2;
const TENSOR_NAME: u32 = 8;
const TENSOR_RAW_DATA: u32 = 9;
const TENSOR_EXTERNAL_DATA: u32 = 13;
const TENSOR_DATA_LOCATION: u32 = 14;
const FLOAT: u64 = 1;
const INT8: u64 = 3;
/// Page-aligned tensors can be memory-mapped by ONNX Runtime.
const ALIGNMENT: u64 = 4096;

struct Field<'a> {
    number: u32,
    /// The whole field including its tag, for copying unchanged.
    raw: &'a [u8],
    /// Contents of a length-delimited field; empty for numbers.
    bytes: &'a [u8],
    value: u64,
}

fn varint(input: &mut &[u8]) -> Result<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = input.split_first().context("Truncated model graph")?;
        *input = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Ok(value);
        }
    }
    bail!("Invalid model graph")
}

fn fields(mut input: &[u8]) -> Result<Vec<Field<'_>>> {
    let mut fields = Vec::new();
    while !input.is_empty() {
        let start = input;
        let tag = varint(&mut input)?;
        let (mut bytes, mut value) = (&input[..0], 0);
        let length = match tag & 7 {
            0 => {
                value = varint(&mut input)?;
                0
            }
            1 => 8,
            2 => varint(&mut input)? as usize,
            5 => 4,
            kind => bail!("Unsupported protobuf wire type {kind}"),
        };
        if length > 0 {
            (bytes, input) = input
                .split_at_checked(length)
                .context("Truncated model graph")?;
        }
        fields.push(Field {
            number: (tag >> 3) as u32,
            raw: &start[..start.len() - input.len()],
            bytes,
            value,
        });
    }
    Ok(fields)
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_number(out: &mut Vec<u8>, number: u32, value: u64) {
    put_varint(out, u64::from(number) << 3);
    put_varint(out, value);
}

fn put_bytes(out: &mut Vec<u8>, number: u32, bytes: &[u8]) {
    put_varint(out, u64::from(number) << 3 | 2);
    put_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn text(field: &Field) -> Result<String> {
    Ok(std::str::from_utf8(field.bytes)?.to_owned())
}

struct Node<'a> {
    raw: &'a [u8],
    name: String,
    op: String,
    inputs: Vec<String>,
    outputs: Vec<String>,
}

fn node(field: &Field<'_>) -> Result<Node<'static>> {
    let mut node = Node {
        raw: &[],
        name: String::new(),
        op: String::new(),
        inputs: Vec::new(),
        outputs: Vec::new(),
    };
    for field in fields(field.bytes)? {
        match field.number {
            NODE_INPUT => node.inputs.push(text(&field)?),
            NODE_OUTPUT => node.outputs.push(text(&field)?),
            NODE_NAME => node.name = text(&field)?,
            NODE_OP_TYPE => node.op = text(&field)?,
            _ => {}
        }
    }
    Ok(node)
}

struct Tensor<'a> {
    fields: Vec<Field<'a>>,
    name: String,
    data_type: u64,
    dims: Vec<u64>,
    /// Offset and length in the external data file.
    external: Option<(u64, u64)>,
}

fn tensor<'a>(field: &Field<'a>) -> Result<Tensor<'a>> {
    let mut tensor = Tensor {
        fields: fields(field.bytes)?,
        name: String::new(),
        data_type: 0,
        dims: Vec::new(),
        external: None,
    };
    let (mut offset, mut length) = (0, None);
    for field in &tensor.fields {
        match field.number {
            TENSOR_NAME => tensor.name = text(field)?,
            TENSOR_DATA_TYPE => tensor.data_type = field.value,
            TENSOR_DIMS if field.bytes.is_empty() => tensor.dims.push(field.value),
            TENSOR_DIMS => {
                let mut packed = field.bytes;
                while !packed.is_empty() {
                    tensor.dims.push(varint(&mut packed)?);
                }
            }
            TENSOR_EXTERNAL_DATA => {
                let entry = fields(field.bytes)?;
                let [key, value] = &entry[..] else {
                    bail!("Invalid external data entry");
                };
                match key.bytes {
                    b"offset" => offset = text(value)?.parse()?,
                    b"length" => length = Some(text(value)?.parse()?),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    tensor.external = length.map(|length| (offset, length));
    Ok(tensor)
}

fn put_node(graph: &mut Vec<u8>, name: &str, op: &str, inputs: &[&str], outputs: &[&str]) {
    let mut node = Vec::new();
    for input in inputs {
        put_bytes(&mut node, NODE_INPUT, input.as_bytes());
    }
    for output in outputs {
        put_bytes(&mut node, NODE_OUTPUT, output.as_bytes());
    }
    put_bytes(&mut node, NODE_NAME, name.as_bytes());
    put_bytes(&mut node, NODE_OP_TYPE, op.as_bytes());
    if op == "Cast" {
        // AttributeProto { name: "to", i: FLOAT, type: INT }
        let mut attribute = Vec::new();
        put_bytes(&mut attribute, 1, b"to");
        put_number(&mut attribute, 3, FLOAT);
        put_number(&mut attribute, 20, 2);
        put_bytes(&mut node, NODE_ATTRIBUTE, &attribute);
    }
    put_bytes(graph, GRAPH_NODE, &node);
}

fn put_inline_tensor(graph: &mut Vec<u8>, name: &str, data_type: u64, length: u64, data: &[u8]) {
    let mut tensor = Vec::new();
    put_number(&mut tensor, TENSOR_DIMS, length);
    put_number(&mut tensor, TENSOR_DATA_TYPE, data_type);
    put_bytes(&mut tensor, TENSOR_NAME, name.as_bytes());
    put_bytes(&mut tensor, TENSOR_RAW_DATA, data);
    put_bytes(graph, GRAPH_INITIALIZER, &tensor);
}

fn put_location(tensor: &mut Vec<u8>, file: &str, offset: u64, length: u64) {
    for (key, value) in [
        ("location", file.to_owned()),
        ("offset", offset.to_string()),
        ("length", length.to_string()),
    ] {
        let mut entry = Vec::new();
        put_bytes(&mut entry, 1, key.as_bytes());
        put_bytes(&mut entry, 2, value.as_bytes());
        put_bytes(tensor, TENSOR_EXTERNAL_DATA, &entry);
    }
    put_number(tensor, TENSOR_DATA_LOCATION, 1);
}

/// Symmetric INT8 with one scale per column of a row-major matrix.
fn quantize(data: &[u8], columns: usize) -> (Vec<u8>, Vec<u8>) {
    let values: Vec<f32> = data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_le_bytes(*bytes))
        .collect();
    let mut peaks = vec![0f32; columns];
    for row in values.chunks_exact(columns) {
        for (peak, value) in peaks.iter_mut().zip(row) {
            *peak = peak.max(value.abs());
        }
    }
    let scales: Vec<f32> = peaks
        .iter()
        .map(|&peak| match peak {
            0.0 => 1.0,
            peak => (f64::from(peak) * 2.0 / 254.0) as f32,
        })
        .collect();
    let weights = values
        .chunks_exact(columns)
        .flat_map(|row| row.iter().zip(&scales))
        .map(|(value, scale)| (value / scale).round_ties_even().clamp(-127.0, 127.0) as i8 as u8)
        .collect();
    let scales = scales
        .iter()
        .flat_map(|scale| scale.to_le_bytes())
        .collect();
    (weights, scales)
}

/// Swaps the rows and columns of an fp32 matrix. `columns` is their number in the result.
fn transpose(data: &[u8], columns: usize) -> Vec<u8> {
    let values = data.as_chunks::<4>().0;
    let rows = values.len() / columns;
    let row = |row| (0..columns).map(move |column| values[column * rows + row]);
    (0..rows).flat_map(row).flatten().collect()
}

struct DataFile {
    out: BufWriter<File>,
    name: String,
    position: u64,
}

impl DataFile {
    /// Appends an aligned tensor and returns its offset.
    fn append(&mut self, data: &[u8]) -> Result<u64> {
        let offset = self.position.next_multiple_of(ALIGNMENT);
        let padding = vec![0; (offset - self.position) as usize];
        self.out.write_all(&padding)?;
        self.out.write_all(data)?;
        self.position = offset + data.len() as u64;
        Ok(offset)
    }
}

/// Writes `<target>` and `<target>.data` from `<source>` and `<source>.data`.
pub fn convert(source: &Path, target: &Path, progress: &mut dyn FnMut(u64)) -> Result<()> {
    let data_path = |path: &Path| {
        let mut name = path.as_os_str().to_owned();
        name.push(".data");
        PathBuf::from(name)
    };
    let model = std::fs::read(source)?;
    let mut weights = File::open(data_path(source))?;
    let total = weights.metadata()?.len().max(1);
    let data_name = data_path(target);
    let mut data = DataFile {
        out: BufWriter::with_capacity(1 << 20, File::create(&data_name)?),
        name: data_name
            .file_name()
            .and_then(|name| name.to_str())
            .context("Invalid model file name")?
            .to_owned(),
        position: 0,
    };

    let model = fields(&model)?;
    let graph = model
        .iter()
        .find(|field| field.number == MODEL_GRAPH)
        .context("The model has no graph")?;
    let graph = fields(graph.bytes)?;
    let mut tensors = Vec::new();
    let mut nodes = Vec::new();
    for field in &graph {
        match field.number {
            GRAPH_INITIALIZER => tensors.push(tensor(field)?),
            GRAPH_NODE => nodes.push(Node {
                raw: field.raw,
                ..node(field)?
            }),
            _ => {}
        }
    }

    let matrices: HashMap<&str, &Tensor> = tensors
        .iter()
        .filter(|tensor| {
            tensor.data_type == FLOAT
                && matches!(tensor.dims[..], [_, _] | [_, _, 1])
                && tensor.external.is_some()
        })
        .map(|tensor| (tensor.name.as_str(), tensor))
        .collect();
    let makers: HashMap<&str, &Node> = nodes
        .iter()
        .flat_map(|node| node.outputs.iter().map(move |name| (name.as_str(), node)))
        .collect();
    let input_of = |name: &str, op: &str| {
        let maker = makers.get(name).filter(|node| node.op == op)?;
        maker.inputs.first().map(String::as_str)
    };
    // The weight of a convolution has the shape [columns, rows, 1] and becomes a matrix
    // in two nodes, which are not needed afterwards.
    let squeezed = |name: &str| input_of(name, "Squeeze");
    let transposed = |name: &str| input_of(name, "Transpose").and_then(squeezed);
    let weight = |node: &Node| {
        let input = node.inputs.get(1).filter(|_| node.op == "MatMul")?;
        let convolution = transposed(input);
        let name = convolution.unwrap_or(input);
        let (&name, tensor) = matrices.get_key_value(name)?;
        (convolution.is_some() == (tensor.dims.len() == 3)).then_some(name)
    };
    let quantized: HashSet<&str> = nodes.iter().filter_map(&weight).collect();
    let reshapes = |node: &Node| {
        let mut outputs = node.outputs.iter();
        outputs.any(|name| {
            let weight = squeezed(name).or_else(|| transposed(name));
            weight.is_some_and(|weight| quantized.contains(weight))
        })
    };
    ensure!(!quantized.is_empty(), "The model has nothing to convert");
    for node in nodes.iter().filter(|node| !reshapes(node)) {
        let shared = node.inputs.iter().enumerate().any(|(index, input)| {
            quantized.contains(input.as_str()) && !(index == 1 && weight(node).is_some())
        });
        ensure!(!shared, "Unexpected use of a weight in {}", node.name);
    }

    let mut out = Vec::new();
    let mut activations = HashSet::new();
    for node in nodes.iter().filter(|node| !reshapes(node)) {
        let Some(weight) = weight(node) else {
            out.extend_from_slice(node.raw);
            continue;
        };
        let (input, output, name) = (&node.inputs[0], &node.outputs[0], &node.name);
        let part = |base: &str, suffix: &str| format!("{base}_{suffix}");
        let [levels, scale, zero] =
            ["quantized", "scale", "zero_point"].map(|suffix| part(input, suffix));
        if activations.insert(input) {
            put_node(
                &mut out,
                &part(input, "quantize"),
                "DynamicQuantizeLinear",
                &[input],
                &[&levels, &scale, &zero],
            );
        }
        let [weight_levels, weight_scale, weight_zero] =
            ["quantized", "scale", "zero_point"].map(|suffix| part(weight, suffix));
        let [scales, integers, floats] =
            ["scales", "integers", "floats"].map(|suffix| part(output, suffix));
        put_node(
            &mut out,
            &part(name, "scales"),
            "Mul",
            &[&scale, &weight_scale],
            &[&scales],
        );
        put_node(
            &mut out,
            &part(name, "integers"),
            "MatMulInteger",
            &[&levels, &weight_levels, &zero, &weight_zero],
            &[&integers],
        );
        put_node(
            &mut out,
            &part(name, "floats"),
            "Cast",
            &[&integers],
            &[&floats],
        );
        put_node(&mut out, name, "Mul", &[&floats, &scales], &[output]);
    }

    let mut read = 0;
    for tensor in &tensors {
        let mut encoded = Vec::new();
        let Some((offset, length)) = tensor.external else {
            for field in &tensor.fields {
                encoded.extend_from_slice(field.raw);
            }
            put_bytes(&mut out, GRAPH_INITIALIZER, &encoded);
            continue;
        };
        let mut bytes = vec![0; length as usize];
        weights.seek(SeekFrom::Start(offset))?;
        weights.read_exact(&mut bytes)?;
        if quantized.contains(tensor.name.as_str()) {
            let (rows, columns) = match tensor.dims[..] {
                [rows, columns] | [columns, rows, 1] => (rows, columns),
                _ => unreachable!("only matrices are converted"),
            };
            ensure!(rows * columns * 4 == length, "Invalid weight size");
            if tensor.dims.len() == 3 {
                bytes = transpose(&bytes, columns as usize);
            }
            let (levels, scales) = quantize(&bytes, columns as usize);
            let name = format!("{}_quantized", tensor.name);
            put_number(&mut encoded, TENSOR_DIMS, rows);
            put_number(&mut encoded, TENSOR_DIMS, columns);
            put_number(&mut encoded, TENSOR_DATA_TYPE, INT8);
            put_bytes(&mut encoded, TENSOR_NAME, name.as_bytes());
            let offset = data.append(&levels)?;
            put_location(&mut encoded, &data.name, offset, levels.len() as u64);
            put_inline_tensor(
                &mut out,
                &format!("{}_scale", tensor.name),
                FLOAT,
                columns,
                &scales,
            );
            put_inline_tensor(
                &mut out,
                &format!("{}_zero_point", tensor.name),
                INT8,
                columns,
                &vec![0; columns as usize],
            );
        } else {
            for field in &tensor.fields {
                if !matches!(field.number, TENSOR_EXTERNAL_DATA | TENSOR_DATA_LOCATION) {
                    encoded.extend_from_slice(field.raw);
                }
            }
            let offset = data.append(&bytes)?;
            put_location(&mut encoded, &data.name, offset, length);
        }
        put_bytes(&mut out, GRAPH_INITIALIZER, &encoded);
        read += length;
        progress((read * 100 / total).min(100));
    }
    data.out.flush()?;

    for field in &graph {
        if !matches!(field.number, GRAPH_NODE | GRAPH_INITIALIZER) {
            out.extend_from_slice(field.raw);
        }
    }
    let mut converted = Vec::new();
    for field in &model {
        if field.number == MODEL_GRAPH {
            put_bytes(&mut converted, MODEL_GRAPH, &out);
        } else {
            converted.extend_from_slice(field.raw);
        }
    }
    std::fs::write(target, converted)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floats(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn external(name: &str, dims: &[u64], offset: u64, length: u64) -> Vec<u8> {
        let mut tensor = Vec::new();
        for &dim in dims {
            put_number(&mut tensor, TENSOR_DIMS, dim);
        }
        put_number(&mut tensor, TENSOR_DATA_TYPE, FLOAT);
        put_bytes(&mut tensor, TENSOR_NAME, name.as_bytes());
        put_location(&mut tensor, "model.onnx.data", offset, length);
        tensor
    }

    #[test]
    fn weights_use_one_symmetric_scale_per_column() {
        let (levels, scales) = quantize(&floats(&[1.0, 0.0, -0.5, 0.0, 0.25, 0.0]), 2);
        assert_eq!(levels, [127, 0, -64i8 as u8, 0, 32, 0]);
        // An all-zero column keeps a usable scale.
        assert_eq!(scales, floats(&[1.0 / 127.0, 1.0]));
    }

    #[test]
    fn constant_matmul_becomes_integer_and_everything_else_is_copied() {
        let base = std::env::temp_dir().join(format!("dictate-onnx-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let mut graph = Vec::new();
        put_node(&mut graph, "first", "MatMul", &["x", "w"], &["y"]);
        put_node(&mut graph, "second", "Add", &["y", "b"], &["z"]);
        put_node(&mut graph, "third", "MatMul", &["z", "z"], &["out"]);
        put_bytes(
            &mut graph,
            GRAPH_INITIALIZER,
            &external("w", &[2, 2], 8, 16),
        );
        put_bytes(&mut graph, GRAPH_INITIALIZER, &external("b", &[2], 0, 8));
        put_bytes(&mut graph, 2, b"name");
        let mut model = Vec::new();
        put_number(&mut model, 1, 10);
        put_bytes(&mut model, MODEL_GRAPH, &graph);
        let source = base.join("model.onnx");
        std::fs::write(&source, model).unwrap();
        let bias = floats(&[5.0, 6.0]);
        let data = [bias.clone(), floats(&[1.0, -2.0, 0.5, 2.0])].concat();
        std::fs::write(base.join("model.onnx.data"), data).unwrap();

        let target = base.join("small.onnx");
        let mut last = 0;
        convert(&source, &target, &mut |percent| last = percent).unwrap();
        assert_eq!(last, 100);

        let model = std::fs::read(&target).unwrap();
        let model = fields(&model).unwrap();
        assert_eq!((model[0].number, model[0].value), (1, 10));
        let graph = fields(model[1].bytes).unwrap();
        let nodes: Vec<_> = graph
            .iter()
            .filter(|field| field.number == GRAPH_NODE)
            .map(|field| node(field).unwrap())
            .collect();
        let ops: Vec<_> = nodes.iter().map(|node| node.op.as_str()).collect();
        assert_eq!(
            ops,
            [
                "DynamicQuantizeLinear",
                "Mul",
                "MatMulInteger",
                "Cast",
                "Mul",
                "Add",
                "MatMul"
            ]
        );
        assert_eq!(nodes[4].outputs, ["y"]);
        assert!(graph.iter().any(|field| field.bytes == b"name"));
        let stored = std::fs::read(base.join("small.onnx.data")).unwrap();
        let tensors: HashMap<_, _> = graph
            .iter()
            .filter(|field| field.number == GRAPH_INITIALIZER)
            .map(|field| tensor(field).unwrap())
            .map(|tensor| (tensor.name.clone(), tensor))
            .collect();
        let bytes = |name: &str| {
            let (offset, length) = tensors[name].external.unwrap();
            assert_eq!(offset % ALIGNMENT, 0);
            &stored[offset as usize..(offset + length) as usize]
        };
        assert_eq!(bytes("w_quantized"), [127, -127i8 as u8, 64, 127]);
        assert_eq!(bytes("b"), bias);
        assert_eq!(tensors["w_scale"].dims, [2]);
        assert_eq!(tensors["w_zero_point"].data_type, INT8);
        assert!(!tensors.contains_key("w"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn convolution_weights_become_integer_matrices() {
        let base = std::env::temp_dir().join(format!("dictate-conv-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let mut graph = Vec::new();
        put_node(&mut graph, "squeeze", "Squeeze", &["w", "axis"], &["s"]);
        put_node(&mut graph, "transpose", "Transpose", &["s"], &["t"]);
        put_node(&mut graph, "matmul", "MatMul", &["x", "t"], &["y"]);
        let weight = external("w", &[3, 2, 1], 0, 24);
        put_bytes(&mut graph, GRAPH_INITIALIZER, &weight);
        let mut model = Vec::new();
        put_bytes(&mut model, MODEL_GRAPH, &graph);
        let (source, target) = (base.join("model.onnx"), base.join("small.onnx"));
        std::fs::write(&source, model).unwrap();
        // Three columns with two rows each.
        let data = floats(&[1.0, -0.5, 0.0, 0.0, 2.0, 4.0]);
        std::fs::write(base.join("model.onnx.data"), data).unwrap();
        convert(&source, &target, &mut |_| {}).unwrap();

        let stored = std::fs::read(base.join("small.onnx.data")).unwrap();
        assert_eq!(stored, [127, 0, 64, -64i8 as u8, 0, 127]);
        let model = std::fs::read(&target).unwrap();
        let graph = fields(fields(&model).unwrap()[0].bytes).unwrap();
        let nodes = graph.iter().filter(|field| field.number == GRAPH_NODE);
        let ops: Vec<_> = nodes.map(|field| node(field).unwrap().op).collect();
        // The nodes that gave the weight its shape are gone.
        assert_eq!(ops.len(), 5);
        assert_eq!(ops[2], "MatMulInteger");
        // Nothing is left to convert.
        assert!(convert(&target, &base.join("again.onnx"), &mut |_| {}).is_err());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn truncated_graphs_are_rejected() {
        assert!(fields(&[0x0a, 5, 1]).is_err());
        assert!(fields(&[0x80]).is_err());
    }
}
