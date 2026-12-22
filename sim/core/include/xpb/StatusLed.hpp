#ifndef XPB_STATUS_LED_HPP
#define XPB_STATUS_LED_HPP

#include <cstdint>

#include "xpb/Scenario.hpp"
#include "xpb/Simulator.hpp"

namespace xpb {

// One LED, two messages. Session: slow blink = idle, fast blink = waiting for the ACK, solid = streaming.
// After a scenario change it first blinks the scenario's number (1 = clean).
class StatusLed {
 public:
  static constexpr auto kLeadInUs = std::uint64_t{500'000u};
  static constexpr auto kCountUs = std::uint64_t{300'000u};

  constexpr auto announce(Scenario scenario, std::uint64_t now_us) noexcept -> void {
    blinks_ = static_cast<std::uint32_t>(scenario) + 1u;
    announce_us_ = now_us;
  }

  [[nodiscard]] constexpr auto on(SessionState state, std::uint64_t now_us) const noexcept -> bool {
    const auto elapsed = now_us - announce_us_;
    if (blinks_ != 0u && elapsed < 2u * kLeadInUs + blinks_ * kCountUs) {
      const auto counting = elapsed >= kLeadInUs && elapsed < kLeadInUs + blinks_ * kCountUs;
      return counting && (elapsed - kLeadInUs) % kCountUs < kCountUs / 2u;
    }
    switch (state) {
      case SessionState::Idle:
        return now_us % 1'000'000u < 100'000u;
      case SessionState::WaitAck:
        return now_us % 200'000u < 100'000u;
      case SessionState::Streaming:
        return true;
    }
    return false;
  }

 private:
  std::uint64_t announce_us_ = 0u;
  std::uint32_t blinks_ = 0u;
};

}  // namespace xpb

#endif
