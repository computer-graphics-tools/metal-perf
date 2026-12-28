#include <metal_stdlib>
using namespace metal;

// Eight independent chains of four lanes keep the multiply-add units full despite their latency.
template <typename Lane>
void multiply_add(device float* sink, float2 factors, uint rounds, uint index) {
  const Lane scale = Lane(factors.x);
  const Lane offset = Lane(factors.y);
  Lane chains[CHAINS];
  for (uint chain = 0; chain < CHAINS; chain++) {
    chains[chain] = Lane(index & 1023) * scale + Lane(chain);
  }
  for (uint round = 0; round < rounds; round++) {
#pragma unroll
    for (uint step = 0; step < STEPS; step++) {
#pragma unroll
      for (uint chain = 0; chain < CHAINS; chain++) {
        chains[chain] = fma(chains[chain], scale, offset);
      }
    }
  }
  Lane total = 0;
  for (uint chain = 0; chain < CHAINS; chain++) {
    total += chains[chain];
  }
  if (all(total == Lane(12345))) {
    sink[index] = float(total.x);
  }
}

kernel void fma32(
    device float* sink [[buffer(0)]],
    constant float2& factors [[buffer(1)]],
    constant uint& rounds [[buffer(2)]],
    uint index [[thread_position_in_grid]]
) {
  multiply_add<float4>(sink, factors, rounds, index);
}

kernel void fma16(
    device float* sink [[buffer(0)]],
    constant float2& factors [[buffer(1)]],
    constant uint& rounds [[buffer(2)]],
    uint index [[thread_position_in_grid]]
) {
  multiply_add<half4>(sink, factors, rounds, index);
}
