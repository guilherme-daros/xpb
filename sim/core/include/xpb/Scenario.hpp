#ifndef XPB_SCENARIO_HPP
#define XPB_SCENARIO_HPP

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <string_view>

namespace xpb {

// What the simulated device does. Each one is a situation a client has to survive.
enum class Scenario : std::uint8_t {
  Clean,          // steady rails, slow load change on A, short spikes on B
  FailedReads,    // some sensor reads fail and show up as 65.528 V, as on real hardware
  NoisyLink,      // corrupted and missing frames, stray bytes, and a 700 ms gap every 5 s
  LostHandshake,  // the first two CONFIG frames of every handshake never arrive
  Reboot,         // after 10 s of streaming the device restarts: back to idle, clock at zero
  Extremes,       // load steps from reverse current up to the sensor's full scale
};

struct ScenarioInfo {
  Scenario id;
  std::string_view name;
};

inline constexpr auto kScenarios = std::array{
    ScenarioInfo{Scenario::Clean, "clean"},          ScenarioInfo{Scenario::FailedReads, "failed-reads"},
    ScenarioInfo{Scenario::NoisyLink, "noisy-link"}, ScenarioInfo{Scenario::LostHandshake, "lost-handshake"},
    ScenarioInfo{Scenario::Reboot, "reboot"},        ScenarioInfo{Scenario::Extremes, "extremes"},
};

[[nodiscard]] constexpr auto name_of(Scenario scenario) noexcept -> std::string_view {
  return kScenarios[static_cast<std::size_t>(scenario)].name;
}

[[nodiscard]] constexpr auto next(Scenario scenario) noexcept -> Scenario {
  return kScenarios[(static_cast<std::size_t>(scenario) + 1u) % kScenarios.size()].id;
}

[[nodiscard]] constexpr auto scenario_from(std::string_view name) noexcept -> std::optional<Scenario> {
  for (const auto& info : kScenarios) {
    if (info.name == name) {
      return info.id;
    }
  }
  return std::nullopt;
}

}  // namespace xpb

#endif
