@echo off
rem Flash-all de ejemplo (formato público de los scripts de Xiaomi)
set PRODUCT=merlin
fastboot %* flash boot_a boot.img
fastboot %* flash boot_b boot.img
fastboot %* flash vendor_boot_a vendor_boot.img
fastboot %* flash:raw super super.img
fastboot %* erase metadata
fastboot %* set_active a
fastboot %* getvar product 2>&1 | findstr /r /c:"product:"
fastboot %* oem device-info
fastboot %* reboot bootloader
if %errorlevel% neq 0 goto :error
fastboot %* reboot
:error
