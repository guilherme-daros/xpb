#include <chrono>
#include <cstdint>
#include <span>

#include "consulate/time/Periodic.hpp"
#include "rp2040/board/Pico.hpp"
#include "rp2040/hal/Gpio.hpp"
#include "rp2040/hal/Timer.hpp"
#include "rp2040/usb/UsbSerial.hpp"
#include "xpb/Simulator.hpp"
#include "xpb/StatusLed.hpp"

// A Pico that pretends to be a XIAO PowerBread over USB serial.
//   LED    slow blink = idle, fast blink = waiting for the client's ACK, solid = streaming
//   GP14   connect to GND for a moment to go to the next scenario; the LED then blinks its number

using namespace std::chrono_literals;

namespace {

constexpr auto kButtonPin = 14u;

struct UsbLink {
  // Whole frames only: a partial write would cut a frame in half.
  auto send(std::span<const std::uint8_t> bytes) const noexcept -> bool {
    using rp2040::usb::UsbSerial;
    if (!UsbSerial::connected() || UsbSerial::write_available() < bytes.size()) {
      return false;
    }
    (void)UsbSerial::write(std::as_bytes(bytes));
    UsbSerial::flush();
    return true;
  }
};

}  // namespace

auto main() -> int {
  auto led = rp2040::board::pico::OnboardLed{};
  led.init(/*initial_on=*/false);
  auto button = rp2040::hal::GpioPin<kButtonPin>{};
  button.init_input(rp2040::hal::Pull::Up).set_hysteresis(true);

  const auto timer = rp2040::hal::Timer{};
  auto usb = rp2040::usb::UsbSerial{};
  auto link = UsbLink{};
  auto simulator = xpb::Simulator{link, timer.now_us()};
  auto status = xpb::StatusLed{};
  auto housekeeping = consulate::time::Periodic{20ms, timer.now_us()};  // slow enough to debounce the button
  auto was_pressed = false;
  auto scenario = simulator.scenario();

  while (true) {
    usb.poll();
    const auto now = timer.now_us();

    while (const auto byte = usb.read_byte()) {
      simulator.receive(*byte, now);
    }
    simulator.tick(now);

    if (housekeeping.due(now)) {
      const auto pressed = !button.read_in();
      if (pressed && !was_pressed) {
        simulator.set_scenario(xpb::next(simulator.scenario()), now);
      }
      was_pressed = pressed;
      if (simulator.scenario() != scenario) {  // by the button, or by the client
        scenario = simulator.scenario();
        status.announce(scenario, now);
      }
      led.set(status.on(simulator.state(), now));
    }
  }
}
