#ifndef XPB_SIMULATOR_HPP
#define XPB_SIMULATOR_HPP

#include <algorithm>
#include <array>
#include <concepts>
#include <cstddef>
#include <cstdint>
#include <span>
#include <string_view>

#include "xpb/Protocol.hpp"
#include "xpb/Scenario.hpp"
#include "xpb/Sensor.hpp"

namespace xpb {

// Where the simulator writes. send() takes all of the bytes or none, so a frame is never cut in half by a full
// buffer; it must not block.
template <typename L>
concept Link = requires(L& link, std::span<const std::uint8_t> bytes) {
  { link.send(bytes) } -> std::same_as<bool>;
};

enum class SessionState : std::uint8_t { Idle, WaitAck, Streaming };

struct Counters {
  std::uint32_t sent = 0u;       // DATA frames handed to the link intact
  std::uint32_t dropped = 0u;    // frames the link had no room for
  std::uint32_t sabotaged = 0u;  // frames corrupted or withheld on purpose
};

// The device side of an XPB session. Feed it received bytes and call tick() often; it never blocks or allocates.
template <Link L>
class Simulator {
 public:
  static constexpr auto kDataPeriodUs = std::uint64_t{10'000u};
  static constexpr auto kTextPeriodUs = std::uint64_t{1'000'000u};
  static constexpr auto kAckTimeoutUs = std::uint64_t{500'000u};
  static constexpr auto kConfigAttempts = 3u;
  static constexpr auto kRebootAfterUs = std::uint64_t{10'000'000u};

  Simulator(L& link, std::uint64_t now_us, std::uint32_t seed = 1u) noexcept
      : link_(link), sensor_(seed), faults_(seed ^ 0x5bd1e995u), boot_us_(now_us), next_text_us_(now_us) {}

  auto receive(std::uint8_t byte, std::uint64_t now_us) noexcept -> void {
    const auto type = parser_.feed(byte);
    if (!type) {
      return;
    }
    switch (static_cast<FrameType>(*type)) {
      case FrameType::Start:
        // Ignored while waiting for an ACK (spec 3.3); restarts the handshake while streaming.
        if (state_ != SessionState::WaitAck) {
          state_ = SessionState::WaitAck;
          attempts_ = 0u;
          send_config(now_us);
        }
        break;
      case FrameType::ConfigAck:
        if (state_ == SessionState::WaitAck) {
          state_ = SessionState::Streaming;
          stream_start_us_ = now_us;
          next_data_us_ = now_us + kDataPeriodUs;
        }
        break;
      case FrameType::Stop:
        if (state_ == SessionState::Streaming) {
          go_idle(now_us);
        }
        break;
      case FrameType::SelectScenario:
        if (const auto payload = parser_.payload(); payload.size() == 1u && payload[0] < kScenarios.size()) {
          set_scenario(kScenarios[payload[0]].id, now_us);
        }
        break;
      default:
        break;
    }
  }

  auto tick(std::uint64_t now_us) noexcept -> void {
    switch (state_) {
      case SessionState::Idle:
        if (now_us >= next_text_us_) {
          next_text_us_ = now_us + kTextPeriodUs;
          send_text(now_us);
        }
        break;
      case SessionState::WaitAck:
        if (now_us >= ack_deadline_us_) {
          if (attempts_ >= kConfigAttempts) {
            go_idle(now_us);
          } else {
            send_config(now_us);
          }
        }
        break;
      case SessionState::Streaming:
        if (scenario_ == Scenario::Reboot && now_us - stream_start_us_ >= kRebootAfterUs) {
          reboot(now_us);
        } else if (now_us >= next_data_us_) {
          next_data_us_ += kDataPeriodUs;
          if (next_data_us_ <= now_us) {
            next_data_us_ = now_us + kDataPeriodUs;  // We stalled: carry on instead of sending a burst.
          }
          send_data(now_us);
        }
        break;
    }
  }

  // Takes effect at once; a running session continues. While idle, the device also says which scenario it is now on.
  auto set_scenario(Scenario scenario, std::uint64_t now_us) noexcept -> void {
    scenario_ = scenario;
    stream_start_us_ = now_us;
    if (state_ == SessionState::Idle) {
      auto line = TextLine{};
      send_string(line.add("[XPB simulator] scenario: ").add(name_of(scenario)).add("\n").view());
    }
  }

  [[nodiscard]] auto scenario() const noexcept -> Scenario { return scenario_; }
  [[nodiscard]] auto state() const noexcept -> SessionState { return state_; }
  [[nodiscard]] auto counters() const noexcept -> const Counters& { return counters_; }

 private:
  [[nodiscard]] auto uptime_ms(std::uint64_t now_us) const noexcept -> std::uint32_t {
    return static_cast<std::uint32_t>((now_us - boot_us_) / 1000u);
  }

  auto go_idle(std::uint64_t now_us) noexcept -> void {
    state_ = SessionState::Idle;
    parser_.reset();
    next_text_us_ = now_us + kTextPeriodUs;
  }

  auto reboot(std::uint64_t now_us) noexcept -> void {
    go_idle(now_us);
    boot_us_ = now_us;
    send_string("\r\n[XPB simulator] boot\r\n");
  }

  auto send_config(std::uint64_t now_us) noexcept -> void {
    ++attempts_;
    ack_deadline_us_ = now_us + kAckTimeoutUs;
    if (scenario_ == Scenario::LostHandshake && attempts_ < kConfigAttempts) {
      ++counters_.sabotaged;
      return;
    }
    if (!link_.send(encode_config(Sensor::kShuntOhm, Sensor::kShuntOhm).bytes())) {
      ++counters_.dropped;
    }
  }

  auto send_data(std::uint64_t now_us) noexcept -> void {
    auto frame = encode_data(sensor_.sample(scenario_, uptime_ms(now_us)), uptime_ms(now_us));
    if (scenario_ == Scenario::NoisyLink && sabotage(frame, now_us)) {
      ++counters_.sabotaged;
      return;
    }
    if (link_.send(frame.bytes())) {
      ++counters_.sent;
    } else {
      ++counters_.dropped;
    }
  }

  // True if the frame was damaged or withheld. Damage is a single flipped bit, which the CRC always catches.
  auto sabotage(EncodedFrame& frame, std::uint64_t now_us) noexcept -> bool {
    if ((now_us - stream_start_us_) % 5'000'000u >= 4'300'000u) {
      return true;
    }
    const auto dice = faults_.below(100u);
    if (dice < 2u) {
      const auto bytes = frame.mutable_bytes();
      auto& victim = bytes[4u + faults_.below(static_cast<std::uint32_t>(bytes.size() - 4u))];
      victim = static_cast<std::uint8_t>(victim ^ (1u << faults_.below(8u)));
      (void)link_.send(bytes);
      return true;
    }
    if (dice < 3u) {
      return true;
    }
    if (dice < 5u) {
      // Stray bytes that look like the start of a frame. The LEN is impossible, so the next frame survives.
      constexpr auto kStray = std::array<std::uint8_t, 6>{0x00u, kSync0, kSync0, kSync1, 0x01u, 0xffu};
      (void)link_.send(kStray);
    }
    return false;
  }

  auto send_string(std::string_view text) noexcept -> void {
    auto bytes = std::array<std::uint8_t, 128>{};
    const auto count = std::min(text.size(), bytes.size());
    std::transform(text.begin(), text.begin() + static_cast<std::ptrdiff_t>(count), bytes.begin(),
                   [](char ch) { return static_cast<std::uint8_t>(ch); });
    (void)link_.send(std::span<const std::uint8_t>{bytes}.first(count));
  }

  // Real firmware prints readable text until a session starts, so clients must skip it.
  auto send_text(std::uint64_t now_us) noexcept -> void {
    const auto readings = sensor_.sample(scenario_, uptime_ms(now_us));
    auto line = TextLine{};
    line.add("A: ").add_fixed(readings[0].bus_v).add("V ").add_fixed(milliamps(readings[0]));
    line.add("mA | B: ").add_fixed(readings[1].bus_v).add("V ").add_fixed(milliamps(readings[1])).add("mA\n");
    send_string(line.view());
  }

  [[nodiscard]] static auto milliamps(const ChannelReading& reading) noexcept -> float {
    return reading.shunt_v / Sensor::kShuntOhm * 1000.0f;
  }

  class TextLine {
   public:
    auto add(std::string_view text) noexcept -> TextLine& {
      for (const auto ch : text) {
        if (used_ < buffer_.size()) {
          buffer_[used_] = ch;
          ++used_;
        }
      }
      return *this;
    }

    // Two decimals.
    auto add_fixed(float value) noexcept -> TextLine& {
      if (value < 0.0f) {
        add("-");
        value = -value;
      }
      const auto hundredths = static_cast<std::uint32_t>(value * 100.0f + 0.5f);
      auto digits = std::array<char, 12>{};
      auto pos = digits.size();
      auto rest = hundredths;
      for (auto count = 0; count < 3 || rest != 0u; ++count) {
        if (count == 2) {
          digits[--pos] = '.';
        }
        digits[--pos] = static_cast<char>('0' + rest % 10u);
        rest /= 10u;
      }
      return add(std::string_view{&digits[pos], digits.size() - pos});
    }

    [[nodiscard]] auto view() const noexcept -> std::string_view { return {buffer_.data(), used_}; }

   private:
    std::array<char, 100> buffer_{};
    std::size_t used_ = 0u;
  };

  L& link_;
  Parser parser_{};
  Sensor sensor_;
  Random faults_;
  Counters counters_{};
  Scenario scenario_ = Scenario::Clean;
  SessionState state_ = SessionState::Idle;
  unsigned attempts_ = 0u;
  std::uint64_t boot_us_;
  std::uint64_t next_text_us_;
  std::uint64_t ack_deadline_us_ = 0u;
  std::uint64_t next_data_us_ = 0u;
  std::uint64_t stream_start_us_ = 0u;
};

}  // namespace xpb

#endif
