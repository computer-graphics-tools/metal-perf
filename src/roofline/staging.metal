#include <metal_stdlib>
using namespace metal;

constant uint THREADS = 256;

template <typename Stored, bool COPIED>
void sum_block(
    const device Stored* data, device float4* sink, threadgroup Stored* copied, uint reads, uint group, uint index) {
  constexpr uint COUNT = BLOCK_BYTES / sizeof(Stored);
  // The hash keeps threadgroups that share a core from sharing one of the 64 blocks.
  const device Stored* block = data + (group * 2654435761u >> 26) * COUNT;
  if (COPIED) {
    for (uint i = index; i < COUNT; i += THREADS) {
      copied[i] = block[i];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
  }
  float4 sum = 0;
  for (uint read = 0; read < reads; read++) {
    const uint first = (index + read) % THREADS;
#pragma unroll
    for (uint i = 0; i < COUNT; i += THREADS) {
      sum = fma(sum, 0.5f, float4(COPIED ? copied[first + i] : block[first + i]));
    }
  }
  if (all(sum == 12345)) {
    sink[index] = sum;
  }
}

#define STAGING(name, Stored, COPIED)                                                                \
  kernel void name(                                                                                  \
      device float4* data [[buffer(0)]],                                                             \
      constant uint& reads [[buffer(1)]],                                                            \
      threadgroup Stored* copied [[threadgroup(0)]],                                                 \
      uint group [[threadgroup_position_in_grid]],                                                   \
      uint index [[thread_index_in_threadgroup]]                                                    \
  ) {                                                                                                \
    sum_block<Stored, COPIED>((const device Stored*)data, data, copied, reads, group, index);       \
  }

STAGING(direct_fp32, float4, false)
STAGING(copied_fp32, float4, true)
STAGING(direct_fp16, half4, false)
STAGING(copied_fp16, half4, true)
