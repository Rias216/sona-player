#import <UIKit/UIKit.h>

void *sona_start(const char *directory);
void sona_image(int32_t purpose, uint64_t request, const uint8_t *data, size_t size);
void sona_link(const char *text, bool qr);
void sona_back(void);
bool sona_remote(const char *name, uint64_t value);

UIViewController *sona_controller(void);
void sona_install_media(void);
