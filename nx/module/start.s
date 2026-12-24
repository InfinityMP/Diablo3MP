// SPDX-License-Identifier: GPL-3.0-or-later
// Module header, based on oot-remake-multiplayer/switch/proto/start.s.
// A module starts with a branch and the offset of its MOD0 header, which the game's linker reads.

    .section .text.start, "ax"
    .global __module_start
__module_start:
    b       1f
    .word   __mod0 - __module_start
1:  ret                                 // never entered: the linker calls _init

    .section .rodata.mod0, "a"
    .balign 4
    .global __mod0
__mod0:
    .ascii  "MOD0"
    .word   _DYNAMIC - __mod0
    .word   __bss_start__ - __mod0
    .word   __bss_end__ - __mod0
    .word   __eh_frame_hdr_start - __mod0
    .word   __eh_frame_hdr_end - __mod0
    .word   __module_object - __mod0

    .section .bss.module_object, "aw", %nobits
    .balign 8
__module_object:
    .space  0x200
