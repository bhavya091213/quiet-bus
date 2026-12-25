"""Turns the official ONNX files into the Core ML packages for Apple silicon.

    python3 -I to_coreml.py deepfilternet3 <folder with the .onnx files> <out.mlpackage>
    python3 -I to_coreml.py dpdfnet2 <dpdfnet2_48khz_hr.onnx> <out.mlpackage>

Needs coremltools and onnx (tested with 9.0 and 1.24.0). It
copies the weights and rewrites the operators; nothing is trained or approximated
beyond half precision. A third argument, float32, keeps full precision.

One call handles one frame. What the network remembers goes in and comes out as
ordinary arrays, since Core ML's own state needs macOS 15.

DPDFNet-2 is wrong in half precision, probably because its features overflow. Use
float32, or keep the features and the running averages in full precision.
"""

import sys
from pathlib import Path

import coremltools as ct
import numpy as np
import onnx
from coremltools.converters.mil import Builder as mb
from coremltools.converters.mil.mil import Function, Program, types
from onnx.reference import ReferenceEvaluator


class Graph:
    """Translates nodes one by one. Values are arrays while they are constant."""

    def __init__(self, path, inputs):
        self.model = onnx.load(str(path))
        self.values = {t.name: onnx.numpy_helper.to_array(t) for t in self.model.graph.initializer}
        self.values.update(inputs)
        self.memory_in, self.memory_out = {}, {}

    def run(self, memory):
        self.memory_in = memory
        for node in self.model.graph.node:
            args = [self.values[name] if name else None for name in node.input]
            if all(a is None or isinstance(a, np.ndarray) for a in args):
                feeds = {n: a for n, a in zip(node.input, args) if n}
                results = self.fold(node, feeds)
            else:
                options = {a.name: onnx.helper.get_attribute_value(a) for a in node.attribute}
                results = getattr(self, node.op_type)(node, args, **options)
                results = results if isinstance(results, (list, tuple)) else [results]
            self.values.update(zip(node.output, results))
        return self.values

    def fold(self, node, feeds):
        inputs = [onnx.helper.make_tensor_value_info(
            n, onnx.helper.np_dtype_to_tensor_dtype(a.dtype), a.shape) for n, a in feeds.items()]
        outputs = [onnx.ValueInfoProto(name=name) for name in node.output]
        graph = onnx.helper.make_graph([node], "constant", inputs, outputs)
        opsets = {i.domain: i.version for i in self.model.opset_import}
        return ReferenceEvaluator(graph, opsets=opsets).run(None, feeds)

    # Arithmetic.
    def Add(self, _, a): return mb.add(x=a[0], y=a[1])
    def Sub(self, _, a): return mb.sub(x=a[0], y=a[1])
    def Mul(self, _, a): return mb.mul(x=a[0], y=a[1])
    def Div(self, _, a): return mb.real_div(x=a[0], y=a[1])
    def Sqrt(self, _, a): return mb.sqrt(x=a[0])
    def Relu(self, _, a): return mb.relu(x=a[0])
    def Sigmoid(self, _, a): return mb.sigmoid(x=a[0])
    def Tanh(self, _, a): return mb.tanh(x=a[0])
    def Log(self, _, a): return mb.log(x=a[0], epsilon=0.0)

    def Pow(self, _, a):
        assert np.all(a[1] == 2)
        return mb.mul(x=a[0], y=a[0])

    def ReduceSum(self, _, a, keepdims=1):
        return mb.reduce_sum(x=a[0], axes=a[1].tolist(), keep_dims=bool(keepdims))

    def MatMul(self, _, a): return mb.matmul(x=a[0], y=a[1])

    def Gemm(self, _, a, alpha=1.0, beta=1.0, transA=0, transB=0):
        assert alpha == 1 and beta == 1 and not transA
        weight = a[1] if transB else a[1].T
        return mb.linear(x=a[0], weight=weight, bias=a[2])

    def Einsum(self, _, a, equation):
        # A separate matrix for each group of features.
        assert equation == b"btgi,gih->btgh"
        b, t, g, i = a[0].shape
        apart = mb.reshape(x=a[0], shape=[b * t, g, 1, i])
        return mb.reshape(x=mb.matmul(x=apart, y=a[1][None]), shape=[b, t, g, a[1].shape[2]])

    def LayerNormalization(self, _, a, axis=-1, epsilon=1e-5, stash_type=1):
        return mb.layer_norm(x=a[0], axes=[axis], gamma=a[1], beta=a[2], epsilon=epsilon)

    # Shapes.
    def Shape(self, _, a): return np.array(a[0].shape, np.int64)
    def Reshape(self, _, a, allowzero=0): return self.shaped(a[0], a[1])
    def Flatten(self, _, a, axis=1):
        return self.shaped(a[0], [int(np.prod(a[0].shape[:axis])), -1])

    def shaped(self, x, shape):
        shape = [x.shape[i] if s == 0 else int(s) for i, s in enumerate(shape)]
        return mb.reshape(x=x, shape=shape)

    def Unsqueeze(self, _, a, axes=None):
        return mb.expand_dims(x=a[0], axes=[int(v) for v in (axes or a[1])])

    def Squeeze(self, _, a, axes=None):
        return mb.squeeze(x=a[0], axes=[int(v) for v in (axes or a[1])])

    def Transpose(self, _, a, perm): return mb.transpose(x=a[0], perm=list(perm))
    def Concat(self, _, a, axis): return mb.concat(values=a, axis=axis)

    def Gather(self, _, a, axis=0):
        return mb.gather(x=a[0], indices=a[1].astype(np.int32), axis=axis)

    def Split(self, _, a, axis=0, num_outputs=None):
        return mb.split(x=a[0], split_sizes=a[1].astype(np.int32), axis=axis)

    def Slice(self, _, a):
        rank = len(a[0].shape)
        axes = a[3] if len(a) > 3 else range(rank)
        steps = a[4] if len(a) > 4 else [1] * len(axes)
        begin, end = [0] * rank, list(a[0].shape)
        for axis, first, last, step in zip(axes, a[1], a[2], steps):
            assert step == 1
            begin[axis], end[axis], _ = slice(int(first), int(last)).indices(a[0].shape[axis])
        return mb.slice_by_index(x=a[0], begin=begin, end=end)

    # Layers.
    def conv(self, op, a, pads, strides, dilations, group, **extra):
        half = len(pads) // 2
        pad = [int(p) for pair in zip(pads[:half], pads[half:]) for p in pair]
        bias = {"bias": a[2]} if len(a) > 2 else {}
        return op(x=a[0], weight=a[1], pad_type="custom", pad=pad, strides=list(strides),
                  dilations=list(dilations), groups=group, **bias, **extra)

    def Conv(self, _, a, pads, strides, dilations, group=1, kernel_shape=None):
        return self.conv(mb.conv, a, pads, strides, dilations, group)

    def ConvTranspose(self, _, a, pads, strides, dilations, group=1, kernel_shape=None,
                      output_padding=(0, 0)):
        size = [(a[0].shape[i + 2] - 1) * strides[i] - pads[i] - pads[i + 2]
                + dilations[i] * (kernel_shape[i] - 1) + output_padding[i] + 1 for i in range(2)]
        shape = [a[0].shape[0], a[1].shape[1] * group, *size]
        return self.conv(mb.conv_transpose, a, pads, strides, dilations, group, output_shape=shape)

    def Pad(self, node, a, mode=b"constant"):
        rank = len(a[0].shape)
        before, after = a[1][:rank], a[1][rank:]
        if before[2] + after[2] == 0:
            pad = [int(p) for pair in zip(before, after) for p in pair]
            return mb.pad(x=a[0], pad=pad, mode="constant", constant_val=0.0)
        # Padding in time stands for the frames before this one.
        assert before[2] + after[2] == self.memory_in[node.name].shape[2], (before, after)
        frames = mb.concat(values=[self.memory_in[node.name], a[0]], axis=2)
        begin, end = [0, 0, 1, 0], list(frames.shape)
        self.memory_out[node.name] = mb.slice_by_index(x=frames, begin=begin, end=end)
        return frames

    def GRU(self, node, a, hidden_size, direction=b"forward", linear_before_reset=0):
        """Every step written out: Core ML's own GRU resets before the matrix, not after."""
        assert linear_before_reset == 1
        x, w, r, b = a[0], *(np.asarray(v) for v in a[1:4])
        steps, batch, _ = x.shape
        ways, size = w.shape[0], hidden_size
        assert batch == 1 and ways == (2 if direction == b"bidirectional" else 1)
        if node.name in self.memory_in:
            hidden = self.memory_in[node.name]
        else:
            hidden = np.zeros((1, ways * size), np.float32)

        def gates(matrix, parts):
            # Both directions side by side: rows are [part][way], columns are [way].
            wide = np.zeros((len(parts) * ways * size, ways * matrix.shape[2]), np.float32)
            for i, part in enumerate(parts):
                for way in range(ways):
                    row, col = (i * ways + way) * size, way * matrix.shape[2]
                    block = matrix[way, part * size:(part + 1) * size]
                    wide[row:row + size, col:col + matrix.shape[2]] = block
            return wide

        def bias(parts, offset):
            return np.concatenate([b[way, (offset + part) * size:(offset + part + 1) * size]
                                   for part in parts for way in range(ways)])

        flat = mb.squeeze(x=x, axes=[1])
        if ways == 2:
            flat = mb.concat(values=[flat, mb.reverse(x=flat, axes=[0])], axis=1)
        gate_x = mb.linear(x=flat, weight=gates(w, [0, 1]), bias=bias([0, 1], 0) + bias([0, 1], 3))
        new_x = mb.linear(x=flat, weight=gates(w, [2]), bias=bias([2], 0))
        rows = [mb.split(x=v, num_splits=steps, axis=0) if steps > 1 else [v] for v in (gate_x, new_x)]
        outputs = []
        for gate_row, new_row in zip(*rows):
            gate = mb.linear(x=hidden, weight=gates(r, [0, 1]))
            keep, reset = mb.split(x=mb.sigmoid(x=mb.add(x=gate, y=gate_row)), num_splits=2, axis=1)
            recalled = mb.linear(x=hidden, weight=gates(r, [2]), bias=bias([2], 3))
            fresh = mb.tanh(x=mb.add(x=new_row, y=mb.mul(x=reset, y=recalled)))
            hidden = mb.add(x=fresh, y=mb.mul(x=keep, y=mb.sub(x=hidden, y=fresh)))
            outputs.append(hidden)
        self.memory_out[node.name] = hidden
        out = mb.concat(values=outputs, axis=0) if steps > 1 else hidden
        if ways == 2:
            there, back = mb.split(x=out, num_splits=2, axis=1)
            out = mb.concat(values=[there, mb.reverse(x=back, axes=[0])], axis=1)
        shape = [steps, 1, ways, size]
        out = mb.transpose(x=mb.reshape(x=out, shape=shape), perm=[0, 2, 1, 3])
        return [out, mb.reshape(x=hidden, shape=[ways, 1, size])]


def deepfilternet3(folder):
    """All three stages in one network, so that a frame costs one call."""
    spec = {
        "bands": (1, 1, 1, 32), "low_bins": (1, 2, 1, 96),
        "bands_in": (1, 1, 2, 32), "low_bins_in": (1, 2, 2, 96), "skip_in": (1, 64, 4, 96),
        **{f"gru{i}_in": (1, 256) for i in range(5)},
    }

    def build(**x):
        folder_ = Path(folder)
        enc = Graph(folder_ / "enc.onnx", {"feat_erb": x["bands"], "feat_spec": x["low_bins"]})
        v = enc.run({"/erb_conv0/0/Pad": x["bands_in"], "/df_conv0/0/Pad": x["low_bins_in"],
                     "/emb_gru/GRU": x["gru0_in"]})
        erb = Graph(folder_ / "erb_dec.onnx", {k: v[k] for k in ("emb", "e3", "e2", "e1", "e0")})
        gains = erb.run({"/emb_gru/GRU": x["gru1_in"], "/emb_gru/GRU_1": x["gru2_in"]})["m"]
        df = Graph(folder_ / "df_dec.onnx", {k: v[k] for k in ("emb", "c0")})
        taps = df.run({"/df_convp/df_convp.0/Pad": x["skip_in"], "/df_gru/gru/GRU": x["gru3_in"],
                       "/df_gru/gru/GRU_1": x["gru4_in"]})["coefs"]
        kept = [*enc.memory_out.values(), *erb.memory_out.values(), *df.memory_out.values()]
        by_name = {"bands_out": enc.memory_out["/erb_conv0/0/Pad"],
                   "low_bins_out": enc.memory_out["/df_conv0/0/Pad"],
                   "skip_out": df.memory_out["/df_convp/df_convp.0/Pad"]}
        hidden = [k for k in kept if len(k.shape) == 2]
        by_name.update({f"gru{i}_out": h for i, h in enumerate(hidden)})
        return {"gains": gains, "taps": taps, "snr": v["lsnr"], **by_name}

    return spec, build


def dpdfnet2(path):
    spec = {"spec": (1, 1, 481, 2), "memory_in": (56436,)}

    def build(**x):
        v = Graph(path, {"spec": x["spec"], "state_in": x["memory_in"]}).run({})
        return {"clean": v["spec_e"], "memory_out": v["state_out"]}

    return spec, build


def convert(spec, build, out, precision):
    specs = {name: mb.placeholder(shape=shape, dtype=types.fp32) for name, shape in spec.items()}
    program = Program()
    with Function(specs, opset_version=ct.target.iOS17) as function:
        results = build(**function.inputs)
        function.set_outputs([mb.identity(x=value, name=name) for name, value in results.items()])
    program.add_function("main", function)
    model = ct.convert(program, minimum_deployment_target=ct.target.macOS14,
                       compute_precision=precision, skip_model_load=True)
    model.save(out)


if __name__ == "__main__":
    kind, source, target = sys.argv[1:4]
    full = sys.argv[4:] == ["float32"]
    convert(*{"deepfilternet3": deepfilternet3, "dpdfnet2": dpdfnet2}[kind](source), target,
            ct.precision.FLOAT32 if full else ct.precision.FLOAT16)
