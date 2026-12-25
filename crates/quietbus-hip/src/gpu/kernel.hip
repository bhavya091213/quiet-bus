// Runs a whole network in one launch, one work-item per neuron.
//
// The driver ships a compiler but no HIP headers, so this uses clang's own
// builtins and attributes. The arithmetic is ported from RNNoise and
// nnnoiseless (BSD-3, see NOTICE-RNNOISE) and must stay in step with
// network.rs.
//
// The host defines GROUP, MAX_VALUES and MAX_SLOTS, and has checked every size
// and offset, so each loop here is bounded.

#define DEVICE static inline __attribute__((device, always_inline))

struct Slot {
    unsigned offset;
    unsigned len;
};

struct Layer {
    unsigned kind; // 0: dense, 1: GRU
    unsigned activation; // 0: tanh, 1: sigmoid, 2: ReLU
    unsigned neurons;
    unsigned output;
    unsigned bias;
    unsigned weights;
    unsigned recurrent;
    unsigned slot_count;
    Slot slots[MAX_SLOTS];
};

// Waits until every work-item is here and can see the others' writes.
DEVICE void sync() {
    __builtin_amdgcn_fence(__ATOMIC_RELEASE, "workgroup");
    __builtin_amdgcn_s_barrier();
    __builtin_amdgcn_fence(__ATOMIC_ACQUIRE, "workgroup");
}

DEVICE float tansig(const float* table, float x) {
    // Reversed to catch NaN.
    if (!(x < 8.0f)) return 1.0f;
    if (!(x > -8.0f)) return -1.0f;
    const float sign = x < 0.0f ? -1.0f : 1.0f;
    x = x < 0.0f ? -x : x;
    const float nearest = __builtin_floorf(0.5f + 25.0f * x);
    x = x - 0.04f * nearest;
    const float y = table[(unsigned)nearest];
    const float slope = 1.0f - y * y;
    return sign * (y + x * slope * (1.0f - y * x));
}

DEVICE float sigmoid(const float* table, float x) {
    return 0.5f + 0.5f * tansig(table, 0.5f * x);
}

DEVICE float activate(const float* table, unsigned activation, float x) {
    if (activation == 0) return tansig(table, x);
    if (activation == 1) return sigmoid(table, x);
    return x > 0.0f ? x : 0.0f;
}

// Bias plus weighted inputs for one row. `stride` is the rows per input.
DEVICE float input_sum(const Layer& layer, const float* weights, const float* values,
                       unsigned stride, unsigned row) {
    float sum = weights[layer.bias + row];
    const float* weight = weights + layer.weights + row;
    for (unsigned s = 0; s < layer.slot_count; s++) {
        const Slot slot = layer.slots[s];
        for (unsigned i = 0; i < slot.len; i++, weight += stride) {
            sum += *weight * values[slot.offset + i];
        }
    }
    return sum;
}

extern "C" __attribute__((global)) void run_network(
    const Layer* layers, const float* weights, const float* in, float* out,
    unsigned* done, unsigned layer_count, unsigned input_len, unsigned value_len,
    unsigned ticket) {
    __attribute__((shared)) float values[MAX_VALUES];
    __attribute__((shared)) float kept[GROUP]; // Memory times the reset gate.
    const float* table = weights;
    const unsigned me = __builtin_amdgcn_workitem_id_x();

    for (unsigned i = me; i < value_len; i += GROUP) values[i] = in[i];
    sync();

    for (unsigned l = 0; l < layer_count; l++) {
        const Layer layer = layers[l];
        const unsigned n = layer.neurons;
        const bool active = me < n;
        float result = 0.0f;
        if (layer.kind == 0) {
            if (active) {
                result = activate(table, layer.activation,
                                  input_sum(layer, weights, values, n, me));
            }
        } else {
            const unsigned stride = 3 * n;
            const float* memory = values + layer.output;
            const float* recurrent = weights + layer.recurrent + me;
            float update = 0.0f;
            if (active) {
                update = input_sum(layer, weights, values, stride, me);
                float reset = input_sum(layer, weights, values, stride, n + me);
                for (unsigned i = 0; i < n; i++) {
                    update += recurrent[i * stride] * memory[i];
                    reset += recurrent[i * stride + n] * memory[i];
                }
                update = sigmoid(table, update);
                kept[me] = memory[me] * sigmoid(table, reset);
            }
            sync();
            if (active) {
                float sum = input_sum(layer, weights, values, stride, 2 * n + me);
                for (unsigned i = 0; i < n; i++) {
                    sum += recurrent[i * stride + 2 * n] * kept[i];
                }
                result = update * memory[me] +
                         (1.0f - update) * activate(table, layer.activation, sum);
            }
        }
        // Everyone must finish reading before anyone writes.
        sync();
        if (active) values[layer.output + me] = result;
        sync();
    }

    for (unsigned i = me; i < value_len; i += GROUP) {
        if (i >= input_len) out[i] = values[i];
    }
    if (me == 0) *done = ticket;
}
