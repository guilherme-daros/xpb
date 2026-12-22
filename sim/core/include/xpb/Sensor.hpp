#ifndef XPB_SENSOR_HPP
#define XPB_SENSOR_HPP

#include <array>
#include <cstdint>

#include "xpb/Protocol.hpp"
#include "xpb/Scenario.hpp"

namespace xpb {

// Small, fast and repeatable: the same seed always produces the same run.
class Random {
 public:
  constexpr explicit Random(std::uint32_t seed) noexcept : state_(seed != 0u ? seed : 1u) {}

  constexpr auto next() noexcept -> std::uint32_t {
    state_ ^= state_ << 13u;
    state_ ^= state_ >> 17u;
    state_ ^= state_ << 5u;
    return state_;
  }
  constexpr auto below(std::uint32_t limit) noexcept -> std::uint32_t { return next() % limit; }
  constexpr auto between(std::int32_t low, std::int32_t high) noexcept -> std::int32_t {
    return low + static_cast<std::int32_t>(below(static_cast<std::uint32_t>(high - low + 1)));
  }
  constexpr auto percent(std::uint32_t chance) noexcept -> bool { return below(100u) < chance; }

 private:
  std::uint32_t state_;
};

// An INA3221 with two loads attached. Works in the sensor's own steps (8 mV bus, 40 uV shunt), so readings are
// quantized the way real ones are, and no floating-point maths library is needed.
class Sensor {
 public:
  static constexpr auto kShuntOhm = 0.050f;
  static constexpr auto kFailedBusV = 8191.0f * 0.008f;  // a failed I2C read returns 0xFFFF
  static constexpr auto kFailedShuntV = -1.0f * 0.000040f;

  constexpr explicit Sensor(std::uint32_t seed) noexcept : random_(seed) {}

  constexpr auto sample(Scenario scenario, std::uint32_t ms) noexcept -> std::array<ChannelReading, 2> {
    auto a = Raw{.bus = steps_from_mv(5000), .shunt = steps_from_ma(triangle(ms, 2000u, 40, 60))};
    auto b =
        Raw{.bus = steps_from_mv(3300), .shunt = steps_from_ma(random_.percent(2u) ? random_.between(80, 150) : 30)};
    if (scenario == Scenario::Extremes) {
      constexpr auto kLoadsMa = std::array<std::int32_t, 6>{0, 5, 500, 3200, -100, 50};
      const auto load = kLoadsMa[(ms / 2000u) % kLoadsMa.size()];
      a.shunt = steps_from_ma(load);
      a.bus = steps_from_mv(5000 - load / 10);  // the rail sags under load
    }
    a.bus += random_.between(-2, 2);
    b.bus += random_.between(-1, 1);

    auto readings = std::array{to_reading(a), to_reading(b)};
    if (scenario == Scenario::FailedReads) {
      for (auto& reading : readings) {
        if (random_.percent(2u)) {
          reading.bus_v = kFailedBusV;
        }
        if (random_.percent(2u)) {
          reading.shunt_v = kFailedShuntV;
        }
      }
    }
    return readings;
  }

 private:
  struct Raw {
    std::int32_t bus;
    std::int32_t shunt;
  };

  static constexpr auto steps_from_mv(std::int32_t mv) noexcept -> std::int32_t { return mv / 8; }
  // Through 50 mOhm, 1 mA drops 50 uV; one step is 40 uV.
  static constexpr auto steps_from_ma(std::int32_t ma) noexcept -> std::int32_t { return ma * 50 / 40; }

  static constexpr auto triangle(std::uint32_t ms, std::uint32_t period_ms, std::int32_t low,
                                 std::int32_t high) noexcept -> std::int32_t {
    const auto half = period_ms / 2u;
    const auto phase = ms % period_ms;
    const auto rise = static_cast<std::int32_t>(phase < half ? phase : period_ms - phase);
    return low + (high - low) * rise / static_cast<std::int32_t>(half);
  }

  static constexpr auto to_reading(Raw raw) noexcept -> ChannelReading {
    return {.bus_v = static_cast<float>(raw.bus) * 0.008f, .shunt_v = static_cast<float>(raw.shunt) * 0.000040f};
  }

  Random random_;
};

}  // namespace xpb

#endif
