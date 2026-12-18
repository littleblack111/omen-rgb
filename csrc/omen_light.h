#ifndef OMEN_LIGHT_H
#define OMEN_LIGHT_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define OMEN_LIGHT_OK 0
#define OMEN_LIGHT_ERR_WRITE (-1)
#define OMEN_LIGHT_ERR_ARG (-2)
#define OMEN_LIGHT_ERR_HANDLE (-3)

typedef struct {
	uint8_t r;
	uint8_t g;
	uint8_t b;
} omen_light_color;

void *omen_light_open(void);
void omen_light_close(void *handle);
int omen_light_send_off(void *handle, uint8_t led, uint8_t power);
int omen_light_send_static(void *handle, uint8_t led, uint8_t power, omen_light_color color);
int omen_light_send_changing(void *handle, uint8_t led, uint8_t power, uint8_t mode, uint8_t speed, uint8_t theme, const omen_light_color *colors, size_t color_count);

#ifdef __cplusplus
}
#endif

#endif
