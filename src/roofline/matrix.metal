#include <metal_stdlib>
#include <metal_tensor>
#include <MetalPerformancePrimitives/MetalPerformancePrimitives.h>
using namespace metal;
using namespace mpp::tensor_ops;

constant constexpr auto DESCRIPTOR = matmul2d_descriptor(
    ROWS, COLUMNS, DEPTH, false, true, true, matmul2d_descriptor::mode::multiply_accumulate
);
using Product = matmul2d<DESCRIPTOR, execution_simdgroup>;

// Small numbers that the compiler cannot know, since `one` comes from a buffer. Tiles differ in `offset`.
template <typename Input, typename Tile>
void fill(thread Tile& tile, uint offset, int factor, uint one) {
  for (ushort i = 0; i < tile.get_capacity(); ++i) {
    tile[i] = Input(factor * int((offset + i) % 3 + one));
  }
}

// Multiplies registers only. A round multiplies 16 different pairs, since a compiler may compute equal products once.
// The right tiles hold one tile times 1, -2, -3 and 4, so a round adds zero: the sums stay small and exact in every
// type, and end where they began.
// Reports if the sums do not end where they began, or if a last product of ones adds something else than its depth.
template <typename Input, typename Sum>
[[kernel]] void multiply(
    device uint* wrong [[buffer(0)]],
    constant uint& one [[buffer(1)]],
    constant uint& rounds [[buffer(2)]],
    uint lane [[thread_index_in_simdgroup]]
) {
  using Left = typename Product::template cooperative_tensor_left_input_t<Input, Input, Sum>;
  using Right = typename Product::template cooperative_tensor_right_input_t<Input, Input, Sum>;
  Product product;
  // Metal has no arrays of cooperative tensors.
  Left a, b, c, d;
  fill<Input>(a, lane, 1, one);
  fill<Input>(b, lane + 1, 1, one);
  fill<Input>(c, lane + 2, 1, one);
  fill<Input>(d, lane, -1, one);
  Right e, f, g, h;
  fill<Input>(e, lane, 1, one);
  fill<Input>(f, lane, -2, one);
  fill<Input>(g, lane, -3, one);
  fill<Input>(h, lane, 4, one);
  typename Product::template cooperative_tensor_destination_t<Left, Right, Sum> sums;
  for (ushort i = 0; i < sums.get_capacity(); ++i) {
    sums[i] = Sum(one);
  }
  for (uint round = 0; round < rounds; ++round) {
    product.run(a, e, sums);
    product.run(a, f, sums);
    product.run(a, g, sums);
    product.run(a, h, sums);
    product.run(b, e, sums);
    product.run(b, f, sums);
    product.run(b, g, sums);
    product.run(b, h, sums);
    product.run(c, e, sums);
    product.run(c, f, sums);
    product.run(c, g, sums);
    product.run(c, h, sums);
    product.run(d, e, sums);
    product.run(d, f, sums);
    product.run(d, g, sums);
    product.run(d, h, sums);
  }
  for (ushort i = 0; i < a.get_capacity(); ++i) {
    a[i] = Input(one);
  }
  for (ushort i = 0; i < e.get_capacity(); ++i) {
    e[i] = Input(one);
  }
  product.run(a, e, sums);
  for (ushort i = 0; i < sums.get_capacity(); ++i) {
    if (sums[i] != Sum(one + DEPTH)) {
      wrong[0] = 1;
    }
  }
}

template [[host_name("int8")]] [[kernel]] void
multiply<int8_t, int>(device uint*, constant uint&, constant uint&, uint);
template [[host_name("bf16")]] [[kernel]] void
multiply<bfloat, float>(device uint*, constant uint&, constant uint&, uint);
