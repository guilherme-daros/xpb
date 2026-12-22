#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <span>
#include <string>
#include <vector>

#include "xpb/Simulator.hpp"
#include "xpb/StatusLed.hpp"

namespace {

auto g_failures = 0;

#define CHECK(condition)                                                  \
  do {                                                                    \
    if (!(condition)) {                                                   \
      std::printf("%s:%d: failed: %s\n", __FILE__, __LINE__, #condition); \
      ++g_failures;                                                       \
    }                                                                     \
  } while (false)

using Bytes = std::vector<std::uint8_t>;

// Worked out separately from the spec by polynomial long division, not with crc8().
const auto kStart = Bytes{0xaa, 0x55, 0xc0, 0x00, 0xaa};
const auto kAck = Bytes{0xaa, 0x55, 0xc1, 0x00, 0x5e};
const auto kStop = Bytes{0xaa, 0x55, 0xc2, 0x00, 0x73};
const auto kConfig = Bytes{0xaa, 0x55, 0xfe, 0x09, 0xcd, 0xcc, 0x4c, 0x3d, 0xcd, 0xcc, 0x4c, 0x3d, 0x01, 0x82};
const auto kData = Bytes{0xaa, 0x55, 0x01, 0x14, 0x00, 0x00, 0xa0, 0x40, 0x0a, 0xd7, 0x23, 0x3b, 0x33,
                         0x33, 0x53, 0x40, 0xa6, 0x9b, 0xc4, 0x3a, 0x04, 0x03, 0x02, 0x01, 0x88};

struct FakeLink {
  bool full = false;
  std::vector<Bytes> sent = {};
  auto send(std::span<const std::uint8_t> bytes) -> bool {
    if (full) {
      return false;
    }
    sent.emplace_back(bytes.begin(), bytes.end());
    return true;
  }
};

struct Bench {
  FakeLink link = {};
  std::uint64_t now = 1'000'000u;
  xpb::Simulator<FakeLink> sim{link, now, 7u};

  auto send(const Bytes& bytes) -> void {
    for (const auto byte : bytes) {
      sim.receive(byte, now);
    }
  }
  auto run_ms(std::uint64_t ms) -> void {
    for (auto step = std::uint64_t{0}; step < ms; ++step) {
      now += 1000u;
      sim.tick(now);
    }
  }
  auto start_streaming() -> void {
    send(kStart);
    send(kAck);
    link.sent.clear();
  }
  auto count(const Bytes& frame) const -> std::size_t {
    return static_cast<std::size_t>(std::count(link.sent.begin(), link.sent.end(), frame));
  }
};

auto same(std::span<const std::uint8_t> actual, const Bytes& expected) -> bool {
  return std::equal(actual.begin(), actual.end(), expected.begin(), expected.end());
}

auto f32(const Bytes& frame, std::size_t offset) -> float {
  auto bits = std::uint32_t{0};
  for (auto index = std::size_t{0}; index < 4u; ++index) {
    bits |= std::uint32_t{frame[4u + offset + index]} << (8u * index);
  }
  return std::bit_cast<float>(bits);
}

auto test_encoding() -> void {
  CHECK(same(xpb::EncodedFrame{xpb::FrameType::Start}.bytes(), kStart));
  CHECK(same(xpb::EncodedFrame{xpb::FrameType::ConfigAck}.bytes(), kAck));
  CHECK(same(xpb::EncodedFrame{xpb::FrameType::Stop}.bytes(), kStop));
  CHECK(same(xpb::encode_config(0.05f, 0.05f).bytes(), kConfig));
  CHECK(same(xpb::encode_data({{{5.0f, 0.0025f}, {3.3f, 0.0015f}}}, 0x01020304u).bytes(), kData));
}

auto test_parser() -> void {
  auto parser = xpb::Parser{};
  auto found = 0;
  const auto feed = [&](const Bytes& bytes) {
    for (const auto byte : bytes) {
      found += parser.feed(byte).has_value() ? 1 : 0;
    }
  };
  feed({'A', ':', ' ', '5', '.', '0', '\n', 0xaa});  // text, then a doubled sync byte
  feed(kData);
  CHECK(found == 1);
  CHECK(same(parser.payload(), Bytes(kData.begin() + 4, kData.end() - 1)));

  auto damaged = kData;
  damaged[10] ^= 0x04u;
  feed(damaged);
  CHECK(found == 1);
  feed({0xaa, 0x55, 0x01, 33u});  // longer than any frame: rescan at once
  feed(kStart);
  CHECK(found == 2);

  auto longest = xpb::EncodedFrame{xpb::FrameType::Data};
  for (auto index = std::size_t{0}; index < xpb::kMaxPayload; ++index) {
    longest.add_u8(static_cast<std::uint8_t>(index));
  }
  feed(Bytes(longest.bytes().begin(), longest.bytes().end()));
  CHECK(found == 3);
  CHECK(parser.payload().size() == xpb::kMaxPayload);
}

auto test_session() -> void {
  auto bench = Bench{};
  bench.send(kAck);  // means nothing while idle
  bench.send(kStop);
  CHECK(bench.sim.state() == xpb::SessionState::Idle);
  bench.send(kStart);
  CHECK(bench.sim.state() == xpb::SessionState::WaitAck);
  CHECK(bench.link.sent == std::vector<Bytes>{kConfig});
  bench.send(kStart);  // ignored while waiting
  CHECK(bench.link.sent.size() == 1u);
  bench.send(kAck);
  CHECK(bench.sim.state() == xpb::SessionState::Streaming);

  bench.link.sent.clear();
  bench.run_ms(1000u);
  CHECK(bench.link.sent.size() == 100u);
  CHECK(std::all_of(bench.link.sent.begin(), bench.link.sent.end(), [](const Bytes& f) { return f.size() == 25u; }));

  bench.link.sent.clear();
  bench.send(kStart);  // reconnect without STOP
  CHECK(bench.sim.state() == xpb::SessionState::WaitAck);
  CHECK(bench.link.sent == std::vector<Bytes>{kConfig});
  bench.send(kAck);
  bench.send(kStop);
  CHECK(bench.sim.state() == xpb::SessionState::Idle);
}

auto test_ack_timeout() -> void {
  auto bench = Bench{};
  bench.send(kStart);
  bench.run_ms(499u);
  CHECK(bench.count(kConfig) == 1u);
  bench.run_ms(1u);
  CHECK(bench.count(kConfig) == 2u);
  bench.run_ms(999u);
  CHECK(bench.count(kConfig) == 3u);
  CHECK(bench.sim.state() == xpb::SessionState::WaitAck);
  bench.run_ms(1u);
  CHECK(bench.sim.state() == xpb::SessionState::Idle);
  CHECK(bench.count(kConfig) == 3u);
}

auto test_idle_text() -> void {
  auto bench = Bench{};
  bench.run_ms(3000u);
  CHECK(bench.link.sent.size() == 3u);
  const auto text = std::string(bench.link.sent[0].begin(), bench.link.sent[0].end());
  CHECK(text.starts_with("A: "));
  CHECK(text.find("mA | B: 3.") != std::string::npos);
  CHECK(text.ends_with("mA\n"));
}

auto test_stall_and_full_link() -> void {
  auto bench = Bench{};
  bench.start_streaming();
  bench.now += 5'000'000u;
  bench.sim.tick(bench.now);
  bench.sim.tick(bench.now);
  CHECK(bench.link.sent.size() == 1u);  // no burst after a stall
  bench.link.full = true;
  bench.run_ms(100u);
  CHECK(bench.sim.counters().dropped == 10u);
  CHECK(bench.sim.state() == xpb::SessionState::Streaming);
}

auto test_failed_reads() -> void {
  auto bench = Bench{};
  bench.sim.set_scenario(xpb::Scenario::FailedReads, bench.now);
  bench.start_streaming();
  bench.run_ms(10'000u);
  const auto failed = std::count_if(bench.link.sent.begin(), bench.link.sent.end(),
                                    [](const Bytes& f) { return std::fabs(f32(f, 0u) - 65.528f) < 0.001f; });
  CHECK(failed > 5);
  CHECK(failed < 50);
}

auto test_lost_handshake() -> void {
  auto bench = Bench{};
  bench.sim.set_scenario(xpb::Scenario::LostHandshake, bench.now);
  bench.link.sent.clear();  // the scenario announcement
  bench.send(kStart);
  bench.run_ms(999u);
  CHECK(bench.link.sent.empty());
  bench.run_ms(1u);
  CHECK(bench.link.sent == std::vector<Bytes>{kConfig});
  bench.send(kAck);
  CHECK(bench.sim.state() == xpb::SessionState::Streaming);
}

auto test_reboot() -> void {
  auto bench = Bench{};
  bench.sim.set_scenario(xpb::Scenario::Reboot, bench.now);
  bench.start_streaming();
  bench.run_ms(9'990u);
  CHECK(bench.sim.state() == xpb::SessionState::Streaming);
  bench.run_ms(20u);
  CHECK(bench.sim.state() == xpb::SessionState::Idle);
  bench.start_streaming();
  bench.run_ms(10u);
  CHECK(bench.link.sent.size() == 1u);
  CHECK(bench.link.sent[0][21] == 0u);  // the clock restarted: the timestamp is back below 256 ms
}

auto test_noisy_link() -> void {
  auto bench = Bench{};
  bench.sim.set_scenario(xpb::Scenario::NoisyLink, bench.now);
  bench.start_streaming();
  bench.run_ms(10'000u);
  auto parser = xpb::Parser{};
  auto good = 0u;
  for (const auto& chunk : bench.link.sent) {
    for (const auto byte : chunk) {
      good += parser.feed(byte).has_value() ? 1u : 0u;
    }
  }
  const auto& counters = bench.sim.counters();
  CHECK(good == counters.sent);  // every intact frame survives the noise, and nothing else gets through
  CHECK(counters.sabotaged > 140u);
  CHECK(counters.sent + counters.sabotaged == 1000u);
}

auto test_extremes() -> void {
  auto sensor = xpb::Sensor{3u};
  auto low = 0.0f;
  auto high = 0.0f;
  for (auto ms = 0u; ms < 12'000u; ms += 10u) {
    const auto current = sensor.sample(xpb::Scenario::Extremes, ms)[0].shunt_v / xpb::Sensor::kShuntOhm;
    low = std::min(low, current);
    high = std::max(high, current);
  }
  CHECK(low < -0.09f);
  CHECK(high > 3.1f);
}

auto test_select_scenario() -> void {
  auto bench = Bench{};
  const auto select = [&](std::uint8_t index) {
    const auto frame = xpb::EncodedFrame{xpb::FrameType::SelectScenario}.add_u8(index);
    bench.send(Bytes(frame.bytes().begin(), frame.bytes().end()));
  };
  select(2u);
  CHECK(bench.sim.scenario() == xpb::Scenario::NoisyLink);
  CHECK(bench.link.sent.size() == 1u);
  CHECK(same(bench.link.sent[0], [] {
    const auto text = std::string{"[XPB simulator] scenario: noisy-link\n"};
    return Bytes(text.begin(), text.end());
  }()));
  select(6u);  // no such scenario
  CHECK(bench.sim.scenario() == xpb::Scenario::NoisyLink);
  bench.start_streaming();
  select(0u);
  CHECK(bench.sim.scenario() == xpb::Scenario::Clean);
  CHECK(bench.sim.state() == xpb::SessionState::Streaming);
  CHECK(bench.link.sent.empty());  // never text in the middle of a stream
}

auto test_scenarios_and_led() -> void {
  auto scenario = xpb::Scenario::Clean;
  for (const auto& info : xpb::kScenarios) {
    CHECK(info.id == scenario);
    CHECK(xpb::scenario_from(info.name) == scenario);
    scenario = xpb::next(scenario);
  }
  CHECK(scenario == xpb::Scenario::Clean);
  CHECK(!xpb::scenario_from("nope"));

  auto led = xpb::StatusLed{};
  led.announce(xpb::Scenario::NoisyLink, 0u);
  auto blinks = 0;
  auto was_on = false;
  for (auto now = std::uint64_t{0}; now < 1'900'000u; now += 1000u) {
    const auto on = led.on(xpb::SessionState::Streaming, now);
    blinks += on && !was_on ? 1 : 0;
    was_on = on;
  }
  CHECK(blinks == 3);
  CHECK(led.on(xpb::SessionState::Streaming, 2'000'000u));
}

}  // namespace

auto main() -> int {
  test_encoding();
  test_parser();
  test_session();
  test_ack_timeout();
  test_idle_text();
  test_stall_and_full_link();
  test_failed_reads();
  test_lost_handshake();
  test_reboot();
  test_noisy_link();
  test_extremes();
  test_select_scenario();
  test_scenarios_and_led();
  std::printf("%s\n", g_failures == 0 ? "all passed" : "FAILED");
  return g_failures == 0 ? 0 : 1;
}
