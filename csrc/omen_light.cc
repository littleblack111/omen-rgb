// Adapted from omen-light (https://github.com/littleblack111/omen-light,
// based on https://github.com/chiahsing/omen-light) for omen-rgb.
// The HID report layout and mode logic follow upstream omen_light.cc; the CLI
// entry point is replaced by a handle-based C API so reports can be streamed
// without reopening the device on every write.

#include "omen_light.h"

#include <hidapi/hidapi.h>

#include <cstdint>
#include <cstring>

namespace {

constexpr uint16_t VENDOR_ID = 0x103c;
constexpr uint16_t PRODUCT_ID = 0x84fd;
constexpr uint8_t VERSION = 0x12;
constexpr uint8_t MAX_BRIGHTNESS = 100;
constexpr uint8_t N_LEDS = 8;
constexpr size_t MAX_CUSTOM_COLORS = 6;

struct __attribute__((packed)) Report {
	enum class Mode : uint8_t { STATIC = 1, OFF = 5, BREATHING, CYCLE, BLINKING };

	enum class Type : uint8_t {
		OFF = 0,
		STATIC = 2,
		CHANGING = 10,
	};

	enum class Power : uint8_t { ON = 1, SUSPEND = 2 };

	enum class Theme : uint8_t {
		OFF = 0,
		CUSTOM = 0,
		GALAXY,
		VOLCANO,
		JUNGO,
		OCEAN,
		UNICORN
	};

	enum class Speed : uint8_t { OFF = 0, SLOW, MEDIUM, FAST };

	struct __attribute__((packed)) Color {
		uint8_t r;
		uint8_t g;
		uint8_t b;
	};

	uint8_t report_id;  // always 0
	uint8_t reserved;
	uint8_t version;
	Mode mode;
	uint8_t custom_color_count;  // total number of custom colors
	uint8_t custom_color_id;     // the custom color to set. Starting with 1
	uint8_t reserved2[2];
	Color colors[N_LEDS];
	uint8_t reserved3[40 - sizeof(colors)];
	uint8_t brightness;  // 0-100
	Type type;
	uint8_t reserved4[4];
	uint8_t led;
	Power power;
	Theme theme;
	Speed speed;
};

static_assert(sizeof(Report) == 58, "unexpected HID report size");

bool ValidLed(uint8_t led) { return led >= 1 && led <= N_LEDS; }

bool ValidPower(uint8_t power) {
	return power == static_cast<uint8_t>(Report::Power::ON) || power == static_cast<uint8_t>(Report::Power::SUSPEND);
}

void SetColor(Report* report, uint8_t led, omen_light_color color) {
	Report::Color* slot = &report->colors[led - 1];
	slot->r = color.r;
	slot->g = color.g;
	slot->b = color.b;
}

bool SendReport(hid_device* handle, const Report& report) {
	auto* report_ptr = reinterpret_cast<const uint8_t*>(&report);
	return hid_write(handle, report_ptr, sizeof(report)) >= 0;
}

}  // namespace

extern "C" {

void* omen_light_open(void) {
	if (hid_init() != 0) return nullptr;
	hid_device* handle = hid_open(VENDOR_ID, PRODUCT_ID, nullptr);
	if (handle == nullptr) {
		hid_exit();
		return nullptr;
	}
	return handle;
}

void omen_light_close(void* handle) {
	if (handle == nullptr) return;
	hid_close(static_cast<hid_device*>(handle));
	hid_exit();
}

int omen_light_send_off(void* handle, uint8_t led, uint8_t power) {
	if (handle == nullptr) return OMEN_LIGHT_ERR_HANDLE;
	if (!ValidLed(led) || !ValidPower(power)) return OMEN_LIGHT_ERR_ARG;

	Report report{};
	report.version = VERSION;
	report.led = led;
	report.power = static_cast<Report::Power>(power);
	report.mode = Report::Mode::OFF;
	return SendReport(static_cast<hid_device*>(handle), report) ? OMEN_LIGHT_OK : OMEN_LIGHT_ERR_WRITE;
}

int omen_light_send_static(void* handle, uint8_t led, uint8_t power, omen_light_color color) {
	if (handle == nullptr) return OMEN_LIGHT_ERR_HANDLE;
	if (!ValidLed(led) || !ValidPower(power)) return OMEN_LIGHT_ERR_ARG;

	Report report{};
	report.version = VERSION;
	report.led = led;
	report.power = static_cast<Report::Power>(power);
	report.mode = Report::Mode::STATIC;
	SetColor(&report, led, color);
	report.custom_color_count = 1;
	report.custom_color_id = 1;
	report.brightness = MAX_BRIGHTNESS;
	report.type = Report::Type::STATIC;
	return SendReport(static_cast<hid_device*>(handle), report) ? OMEN_LIGHT_OK : OMEN_LIGHT_ERR_WRITE;
}

int omen_light_send_changing(void* handle, uint8_t led, uint8_t power, uint8_t mode, uint8_t speed, uint8_t theme, const omen_light_color* colors, size_t color_count) {
	if (handle == nullptr) return OMEN_LIGHT_ERR_HANDLE;
	if (!ValidLed(led) || !ValidPower(power)) return OMEN_LIGHT_ERR_ARG;

	bool valid_mode = mode == static_cast<uint8_t>(Report::Mode::BREATHING) || mode == static_cast<uint8_t>(Report::Mode::CYCLE) || mode == static_cast<uint8_t>(Report::Mode::BLINKING);
	if (!valid_mode) return OMEN_LIGHT_ERR_ARG;
	if (speed < static_cast<uint8_t>(Report::Speed::SLOW) || speed > static_cast<uint8_t>(Report::Speed::FAST)) return OMEN_LIGHT_ERR_ARG;
	if (theme > static_cast<uint8_t>(Report::Theme::UNICORN)) return OMEN_LIGHT_ERR_ARG;
	if (theme == static_cast<uint8_t>(Report::Theme::CUSTOM) && (colors == nullptr || color_count < 1 || color_count > MAX_CUSTOM_COLORS)) return OMEN_LIGHT_ERR_ARG;

	hid_device* device = static_cast<hid_device*>(handle);
	Report report{};
	report.version = VERSION;
	report.led = led;
	report.power = static_cast<Report::Power>(power);
	report.mode = static_cast<Report::Mode>(mode);
	report.speed = static_cast<Report::Speed>(speed);
	report.theme = static_cast<Report::Theme>(theme);
	report.brightness = MAX_BRIGHTNESS;
	report.type = Report::Type::CHANGING;

	if (theme == static_cast<uint8_t>(Report::Theme::CUSTOM)) {
		// Custom themes are sent as one report per color, mirroring upstream omen_light.
		report.custom_color_count = static_cast<uint8_t>(color_count);
		for (size_t i = 0; i < color_count; ++i) {
			report.custom_color_id = static_cast<uint8_t>(i + 1);
			SetColor(&report, led, colors[i]);
			if (!SendReport(device, report)) return OMEN_LIGHT_ERR_WRITE;
		}
		return OMEN_LIGHT_OK;
	}

	report.custom_color_count = 1;
	report.custom_color_id = 1;
	return SendReport(device, report) ? OMEN_LIGHT_OK : OMEN_LIGHT_ERR_WRITE;
}

}  // extern "C"
