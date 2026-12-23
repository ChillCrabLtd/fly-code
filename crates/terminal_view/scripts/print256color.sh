#!/usr/bin/env bash

# Tom Hale, 2016. MIT Licence.
# Print out 256 colours, with each number printed in its corresponding colour

set -eu

printable_colours=256

# Return a colour that contrasts with the given colour
# Bash only does integer division, so keep it integral
function contrast_colour {
    local r g b luminance
    colour="$1"

    if (( colour < 16 )); then
        (( colour == 0 )) && printf "15" || printf "0"
        return
    fi

    if (( colour > 231 )); then
        (( colour < 244 )) && printf "15" || printf "0"
        return
    fi

    g=$(( ((colour-16) % 36) / 6 ))

    (( g > 2)) && printf "0" || printf "15"
    return

}

# Print a coloured block with the number of that colour
function print_colour {
    local colour="$1" contrast
    contrast=$(contrast_colour "$1")
    printf "\e[48;5;%sm" "$colour"
    printf "\e[38;5;%sm%3d" "$contrast" "$colour"
    printf "\e[0m "
}

# Starting at $1, print a run of $2 colours
function print_run {
    local i
    for (( i = "$1"; i < "$1" + "$2" && i < printable_colours; i++ )) do
        print_colour "$i"
    done
    printf "  "
}

# Print blocks of colours
function print_blocks {
    local start="$1" i
    local end="$2"
    local block_cols="$3"
    local block_rows="$4"
    local blocks_per_line="$5"
    local block_length=$((block_cols * block_rows))

    for (( i = start; i <= end; i += (blocks_per_line-1) * block_length )) do
        printf "\n"
        for (( row = 0; row < block_rows; row++ )) do
            for (( block = 0; block < blocks_per_line; block++ )) do
                print_run $(( i + (block * block_length) )) "$block_cols"
            done
            (( i += block_cols ))
            printf "\n"
        done
    done
}

print_run 0 16
printf "\n"
print_blocks 16 231 6 6 3
print_blocks 232 255 12 2 1
