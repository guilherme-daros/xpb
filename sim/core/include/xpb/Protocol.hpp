#ifndef XPB_PROTOCOL_HPP
#define XPB_PROTOCOL_HPP

#include <array>
#include <bit>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>

// XPB Binary Protocol v1: frame encoding and parsing. Freestanding, no heap, no I/O.
//
//   AA 55 | TYPE | LEN | PAYLOAD (LEN bytes, little-endian) | CRC8 over TYPE, LEN and PAYLOAD

namespace xpb {

inline constexpr auto kSync0 = std::uint8_t{0xaau};
inline constexpr auto kSync1 = std::uint8_t{0x55u};
inline constexpr auto kProtocolVersion = std::uint8_t{1u};

// Longest payload we accept. Every v1 frame fits; a larger LEN means we locked on to noise.
inline constexpr auto kMaxPayload = std::size_t{32u};
inline constexpr auto kOverhead = std::size_t{5u};
inline constexpr auto kMaxFrame = kMaxPayload + kOverhead;

enum class FrameType : std::uint8_t {
  Data = 0x01u,
  Start = 0xc0u,
  ConfigAck = 0xc1u,
  Stop = 0xc2u,
  Config = 0xfeu,
  // Not part of XPB: one payload byte selects the simulator's scenario. A real board ignores it.
  SelectScenario = 0xe0u,
};

// Polynomial 0x31, init 0, not reflected, no final XOR. The spec calls this "CRC-8/MAXIM", but the catalogued
// CRC-8/MAXIM-DOW is reflected and gives different results.
[[nodiscard]] constexpr auto crc8(std::span<const std::uint8_t> bytes, std::uint8_t crc = 0u) noexcept -> std::uint8_t {
  for (const auto byte : bytes) {
    crc = static_cast<std::uint8_t>(crc ^ byte);
    for (auto bit = 0; bit < 8; ++bit) {
      const auto carry = (crc & 0x80u) != 0u;
      crc = static_cast<std::uint8_t>(crc << 1u);
      if (carry) {
        crc = static_cast<std::uint8_t>(crc ^ 0x31u);
      }
    }
  }
  return crc;
}

// A complete frame, ready to send.
class EncodedFrame {
 public:
  constexpr explicit EncodedFrame(FrameType type) noexcept {
    bytes_[0] = kSync0;
    bytes_[1] = kSync1;
    bytes_[2] = static_cast<std::uint8_t>(type);
    seal();
  }

  constexpr auto add_u8(std::uint8_t value) noexcept -> EncodedFrame& {
    bytes_[4u + length_] = value;
    ++length_;
    seal();
    return *this;
  }

  constexpr auto add_u32(std::uint32_t value) noexcept -> EncodedFrame& {
    for (auto shift = 0u; shift < 32u; shift += 8u) {
      add_u8(static_cast<std::uint8_t>(value >> shift));
    }
    return *this;
  }

  constexpr auto add_f32(float value) noexcept -> EncodedFrame& { return add_u32(std::bit_cast<std::uint32_t>(value)); }

  [[nodiscard]] constexpr auto bytes() const noexcept -> std::span<const std::uint8_t> {
    return std::span{bytes_}.first(length_ + kOverhead);
  }
  [[nodiscard]] constexpr auto mutable_bytes() noexcept -> std::span<std::uint8_t> {
    return std::span{bytes_}.first(length_ + kOverhead);
  }

 private:
  constexpr auto seal() noexcept -> void {
    bytes_[3] = static_cast<std::uint8_t>(length_);
    bytes_[4u + length_] = crc8(std::span<const std::uint8_t>{bytes_}.subspan(2u, length_ + 2u));
  }

  std::array<std::uint8_t, kMaxFrame> bytes_{};
  std::size_t length_ = 0u;
};

struct ChannelReading {
  float bus_v = 0.0f;
  float shunt_v = 0.0f;
};

[[nodiscard]] constexpr auto encode_data(const std::array<ChannelReading, 2>& channels,
                                         std::uint32_t timestamp_ms) noexcept -> EncodedFrame {
  auto frame = EncodedFrame{FrameType::Data};
  for (const auto& channel : channels) {
    frame.add_f32(channel.bus_v).add_f32(channel.shunt_v);
  }
  return frame.add_u32(timestamp_ms);
}

[[nodiscard]] constexpr auto encode_config(float shunt_a_ohm, float shunt_b_ohm) noexcept -> EncodedFrame {
  return EncodedFrame{FrameType::Config}.add_f32(shunt_a_ohm).add_f32(shunt_b_ohm).add_u8(kProtocolVersion);
}

// Finds frames in a byte stream, skipping anything that is not one.
class Parser {
 public:
  // Returns the TYPE byte once a frame with a valid CRC is complete.
  constexpr auto feed(std::uint8_t byte) noexcept -> std::optional<std::uint8_t> {
    switch (state_) {
      case State::Sync0:
        if (byte == kSync0) {
          state_ = State::Sync1;
        }
        return std::nullopt;
      case State::Sync1:
        if (byte == kSync1) {
          state_ = State::Type;
        } else if (byte != kSync0) {  // AA AA 55 is still a valid start.
          state_ = State::Sync0;
        }
        return std::nullopt;
      case State::Type:
        body_[0] = byte;
        state_ = State::Length;
        return std::nullopt;
      case State::Length:
        if (byte > kMaxPayload) {
          state_ = State::Sync0;
          return std::nullopt;
        }
        body_[1] = byte;
        used_ = 2u;
        state_ = State::Body;
        return std::nullopt;
      case State::Body:
        break;
    }
    const auto expected = std::size_t{body_[1]} + 2u;
    if (used_ < expected) {
      body_[used_] = byte;
      ++used_;
      return std::nullopt;
    }
    state_ = State::Sync0;
    if (crc8(std::span<const std::uint8_t>{body_}.first(expected)) != byte) {
      return std::nullopt;
    }
    return body_[0];
  }

  // Payload of the frame feed() just reported; valid until the next feed().
  [[nodiscard]] constexpr auto payload() const noexcept -> std::span<const std::uint8_t> {
    return std::span<const std::uint8_t>{body_}.subspan(2u, body_[1]);
  }

  constexpr auto reset() noexcept -> void { state_ = State::Sync0; }

 private:
  enum class State : std::uint8_t { Sync0, Sync1, Type, Length, Body };

  std::array<std::uint8_t, kMaxPayload + 2u> body_{};  // TYPE, LEN, PAYLOAD
  std::size_t used_ = 0u;
  State state_ = State::Sync0;
};

}  // namespace xpb

#endif
