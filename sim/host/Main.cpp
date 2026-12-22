// The simulator on a Linux pseudo-terminal: a serial port that exists only in software.

#include <fcntl.h>
#include <poll.h>
#include <stdlib.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

#include <array>
#include <cerrno>
#include <charconv>
#include <csignal>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <span>
#include <string>
#include <string_view>
#include <vector>

#include "xpb/Simulator.hpp"

namespace {

volatile auto g_stop = std::sig_atomic_t{0};
volatile auto g_next = std::sig_atomic_t{0};

auto now_us() -> std::uint64_t {
  auto time = timespec{};
  clock_gettime(CLOCK_MONOTONIC, &time);
  return static_cast<std::uint64_t>(time.tv_sec) * 1'000'000u + static_cast<std::uint64_t>(time.tv_nsec) / 1'000u;
}

class PtyLink {
 public:
  explicit PtyLink(int fd) : fd_(fd) {}

  auto set_connected(bool connected) -> void {
    connected_ = connected;
    pending_.clear();
  }

  auto send(std::span<const std::uint8_t> bytes) -> bool {
    flush();
    if (!connected_ || !pending_.empty()) {
      return false;
    }
    pending_.assign(bytes.begin(), bytes.end());
    flush();
    return true;
  }

  // The kernel may take only part of a frame; the rest goes out before anything else does.
  auto flush() -> void {
    while (!pending_.empty()) {
      const auto count = write(fd_, pending_.data(), pending_.size());
      if (count <= 0) {
        return;
      }
      pending_.erase(pending_.begin(), pending_.begin() + count);
    }
  }

 private:
  int fd_;
  bool connected_ = false;
  std::vector<std::uint8_t> pending_;
};

struct Options {
  xpb::Scenario scenario = xpb::Scenario::Clean;
  std::string link = {};
  std::uint32_t seed = 1u;
};

[[noreturn]] auto usage(int status) -> void {
  auto* out = status == 0 ? stdout : stderr;
  std::fputs(
      "usage: xpb-sim [--scenario NAME] [--link PATH] [--seed N]\n\n"
      "Pretends to be a XIAO PowerBread on a virtual serial port. Press Enter (or send SIGUSR1) for the next\n"
      "scenario.\n\nscenarios:",
      out);
  for (const auto& info : xpb::kScenarios) {
    std::fprintf(out, " %.*s", static_cast<int>(info.name.size()), info.name.data());
  }
  std::fputs("\n", out);
  std::exit(status);
}

auto parse(std::span<char*> args) -> Options {
  auto options = Options{};
  for (auto index = std::size_t{1}; index < args.size(); ++index) {
    const auto name = std::string_view{args[index]};
    if (name == "--help" || name == "-h") {
      usage(0);
    }
    if (index + 1u >= args.size()) {
      usage(2);
    }
    const auto value = std::string_view{args[++index]};
    if (name == "--scenario") {
      const auto scenario = xpb::scenario_from(value);
      if (!scenario) {
        usage(2);
      }
      options.scenario = *scenario;
    } else if (name == "--link") {
      options.link = value;
    } else if (name == "--seed") {
      const auto result = std::from_chars(value.data(), value.data() + value.size(), options.seed);
      if (result.ec != std::errc{} || result.ptr != value.data() + value.size()) {
        usage(2);
      }
    } else {
      usage(2);
    }
  }
  return options;
}

auto fail(const char* what) -> int {
  std::fprintf(stderr, "xpb-sim: %s: %s\n", what, std::strerror(errno));
  return 1;
}

auto name_of(xpb::SessionState state) -> const char* {
  switch (state) {
    case xpb::SessionState::Idle:
      return "idle";
    case xpb::SessionState::WaitAck:
      return "waiting for ack";
    case xpb::SessionState::Streaming:
      return "streaming";
  }
  return "?";
}

auto make_raw(int fd) -> void {
  auto settings = termios{};
  if (tcgetattr(fd, &settings) == 0) {
    cfmakeraw(&settings);
    tcsetattr(fd, TCSANOW, &settings);
  }
}

// Whether another program has this terminal, as when started with "&". Reading from it would then suspend us, and
// writing to it would spoil that program's screen.
auto in_background(int terminal) -> bool {
  const auto owner = tcgetpgrp(terminal);
  return owner >= 0 && owner != getpgrp();
}

auto report(const char* text) -> void {
  if (!in_background(STDOUT_FILENO)) {
    std::printf("%s\n", text);
  }
}

}  // namespace

auto main(int argc, char** argv) -> int {
  const auto options = parse(std::span{argv, static_cast<std::size_t>(argc)});

  const auto master = posix_openpt(O_RDWR | O_NOCTTY | O_NONBLOCK | O_CLOEXEC);
  if (master < 0 || grantpt(master) != 0 || unlockpt(master) != 0) {
    return fail("cannot create a pseudo-terminal");
  }
  const auto port = std::string{ptsname(master)};
  // Until the port has been opened once, Linux does not report it as closed.
  close(open(port.c_str(), O_RDWR | O_NOCTTY | O_CLOEXEC));

  if (!options.link.empty()) {
    auto error = std::error_code{};
    if (std::filesystem::is_symlink(options.link, error)) {  // Left over from an earlier run; never a real file.
      std::filesystem::remove(options.link, error);
    }
    std::filesystem::create_symlink(port, options.link, error);
    if (error) {
      std::fprintf(stderr, "xpb-sim: cannot create %s: %s\n", options.link.c_str(), error.message().c_str());
      return 1;
    }
  }

  std::signal(SIGINT, [](int) { g_stop = 1; });
  std::signal(SIGTERM, [](int) { g_stop = 1; });
  std::signal(SIGUSR1, [](int) { g_next = 1; });

  auto link = PtyLink{master};
  auto simulator = xpb::Simulator{link, now_us(), options.seed};
  simulator.set_scenario(options.scenario, now_us());
  std::printf("port: %s\n", options.link.empty() ? port.c_str() : options.link.c_str());
  std::printf("scenario: %s\n", xpb::name_of(options.scenario).data());
  std::fflush(stdout);

  const auto interactive = isatty(STDIN_FILENO) != 0;
  auto connected = false;
  auto state = simulator.state();
  auto scenario = simulator.scenario();
  while (g_stop == 0) {
    const auto keyboard = interactive && !in_background(STDIN_FILENO) ? STDIN_FILENO : -1;
    auto sources = std::array{pollfd{.fd = master, .events = POLLIN, .revents = 0},
                              pollfd{.fd = keyboard, .events = POLLIN, .revents = 0}};
    // A closed port reports POLLHUP at once every time, so then only wait for the keyboard.
    if (!connected) {
      poll(&sources[0], 1, 0);
      poll(&sources[1], 1, 2);
    } else {
      poll(sources.data(), sources.size(), 1);
    }

    const auto open_now = (sources[0].revents & POLLHUP) == 0;
    if (open_now != connected) {
      connected = open_now;
      if (connected) {
        make_raw(master);  // No echo, even if the client is slow to configure the port.
      }
      link.set_connected(connected);
      report(connected ? "opened" : "closed");
    }
    if (connected && (sources[0].revents & POLLIN) != 0) {
      auto buffer = std::array<std::uint8_t, 256>{};
      const auto count = read(master, buffer.data(), buffer.size());
      for (auto index = ssize_t{0}; index < count; ++index) {
        simulator.receive(buffer[static_cast<std::size_t>(index)], now_us());
      }
    }
    if ((sources[1].revents & POLLIN) != 0) {
      auto keys = std::array<char, 64>{};
      if (read(STDIN_FILENO, keys.data(), keys.size()) > 0) {
        g_next = 1;
      } else {
        g_stop = 1;  // Ctrl-D
      }
    }
    if (g_next != 0) {
      g_next = 0;
      simulator.set_scenario(xpb::next(simulator.scenario()), now_us());
    }
    if (simulator.scenario() != scenario) {
      scenario = simulator.scenario();
      report(("scenario: " + std::string{xpb::name_of(scenario)}).c_str());
    }

    simulator.tick(now_us());
    link.flush();
    if (simulator.state() != state) {
      state = simulator.state();
      report(name_of(state));
    }
    std::fflush(stdout);
  }

  if (!options.link.empty()) {
    auto error = std::error_code{};
    std::filesystem::remove(options.link, error);
  }
  const auto& counters = simulator.counters();
  std::printf("%u frames sent, %u dropped, %u sabotaged\n", counters.sent, counters.dropped, counters.sabotaged);
  close(master);
  return 0;
}
