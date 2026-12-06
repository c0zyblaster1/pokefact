#!/usr/bin/env bash
set -u

REPO_URL="https://github.com/c0zyblaster1/pokefact"
IS_TERMUX=0
if [ -n "${PREFIX:-}" ] && [[ "${PREFIX}" == *"com.termux"* ]]; then
    IS_TERMUX=1
fi

IS_TTY=0
if [ -t 1 ]; then
    IS_TTY=1
fi

ESC=$'\033'
RST="${ESC}[0m"
BOLD="${ESC}[1m"

B_TOP="▀"
B_BOT="▄"
B_FULL="█"
B_SHD="░"
TL="╭"
TR="╮"
BL="╰"
BR="╯"
HZ="─"
VT="│"
ML="├"
MR="┤"
STAR="★"
SPARK="✦"
TRI="▸"
DOT="●"

BALL_GRID=(
    "....KKKKKK...."
    "..KKHHTTTTKK.."
    ".KAAHTTTTTAAK."
    ".KAAHTTTTTAAK."
    "KTTTTTTTTTTTTK"
    "KTTTTKKKKTTTTK"
    "KKKKKKBBKKKKKK"
    "KKKKKKBBKKKKKK"
    "KWWWWKKKKWWWWK"
    "KWWWWWWWWWWWSK"
    ".KWWWWWWWWSSK."
    ".KWWWWWSSSSSK."
    "..KKSSSSSSKK.."
    "....KKKKKK...."
)

WOBBLES=(-2 -1 0 1 2 1 0 -1)
SPINNERS=("|" "/" "-" "\\")
TIPS=(
    "PRO TIP: Press [T] during --battle to Terastallize for 2x STAB!"
    "PRO TIP: Flip [Left/Right] in FIGHT to browse a Pokemon's full learnset!"
    "PRO TIP: Catch Pokemon with 6 Pokeball types in --battle to save to --box!"
    "PRO TIP: Try 'pokefact charizard-mega-x --vs gengar --animate'!"
    "PRO TIP: Run 'pokefact --bgm' for the 8-track 8-bit chiptune jukebox!"
    "PRO TIP: Run 'pokefact --showcase mewtwo' and press [F] for all forms!"
    "PRO TIP: Try 'pokefact --tower gengar,charizard-mega-x,lucario' for 3v3!"
)

OUT_LOG=""
ERR_LOG=""
CARGO_PID=""
IN_ALT_SCREEN=0

cleanup() {
    if [ -n "${CARGO_PID:-}" ] && kill -0 "$CARGO_PID" 2>/dev/null; then
        kill "$CARGO_PID" 2>/dev/null || true
        wait "$CARGO_PID" 2>/dev/null || true
    fi
    if [ "$IN_ALT_SCREEN" -eq 1 ]; then
        printf '%s[?25h%s[?1049l%s' "$ESC" "$ESC" "$RST"
        IN_ALT_SCREEN=0
    fi
    rm -f "${OUT_LOG:-}" "${ERR_LOG:-}" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

RES=""
repeat_str() {
    local chunk="$1" n="$2"
    RES=""
    if [ "$n" -le 0 ]; then return; fi
    while [ "$n" -gt 0 ]; do
        if [ $((n & 1)) -eq 1 ]; then RES="${RES}${chunk}"; fi
        n=$((n >> 1))
        if [ "$n" -gt 0 ]; then chunk="${chunk}${chunk}"; fi
    done
}

pad_right() {
    local s="$1" w="$2" len="${#1}"
    if [ "$len" -ge "$w" ]; then
        RES="${s:0:$w}"
    else
        repeat_str " " $((w - len))
        RES="${s}${RES}"
    fi
}

center_str() {
    local s="$1" w="$2" len="${#1}"
    if [ "$len" -ge "$w" ]; then
        RES="${s:0:$w}"
        return
    fi
    local lp=$(( (w - len) / 2 ))
    local rp=$(( w - len - lp ))
    local ls="" rs=""
    repeat_str " " "$lp"; ls="$RES"
    repeat_str " " "$rp"; rs="$RES"
    RES="${ls}${s}${rs}"
}

TW=80
TH=24
get_term_size() {
    local sz=""
    if [ "$IS_TTY" -eq 1 ]; then
        sz="$(stty size </dev/tty 2>/dev/null || stty size 2>/dev/null || true)"
    fi
    if [ -n "$sz" ]; then
        TH="${sz%% *}"
        TW="${sz##* }"
    else
        TW="$(tput cols 2>/dev/null || echo 80)"
        TH="$(tput lines 2>/dev/null || echo 24)"
    fi
    if [ -z "$TW" ] || [ "$TW" -lt 36 ] 2>/dev/null; then TW=36; fi
    if [ -z "$TH" ] || [ "$TH" -lt 16 ] 2>/dev/null; then TH=16; fi
}

STAGE_NAME=""
C_T="" C_H="" C_A="" C_B="" C_AC="" C_SUB=""
set_palette() {
    local stage="$1" frame="$2"
    local glow=0 flash=0
    if [ "$frame" -eq 1 ] || [ "$frame" -eq 3 ]; then glow=1; fi
    if [ "$frame" -eq 5 ]; then flash=1; fi
    case "$stage" in
        0)
            STAGE_NAME="POKE BALL"
            C_T="235;55;55"; C_H="255;145;145"; C_A="235;55;55"
            C_AC="255;95;95"; C_SUB="255;190;120"
            if [ "$flash" -eq 1 ]; then C_B="255;255;255"
            elif [ "$glow" -eq 1 ]; then C_B="255;85;105"
            else C_B="235;240;250"; fi
            ;;
        1)
            STAGE_NAME="GREAT BALL"
            C_T="45;130;250"; C_H="135;200;255"; C_A="240;60;75"
            C_AC="80;205;255"; C_SUB="255;110;125"
            if [ "$flash" -eq 1 ]; then C_B="255;255;255"
            elif [ "$glow" -eq 1 ]; then C_B="90;225;255"
            else C_B="235;240;250"; fi
            ;;
        2)
            STAGE_NAME="ULTRA BALL"
            C_T="48;52;70"; C_H="105;115;140"; C_A="255;215;50"
            C_AC="255;215;70"; C_SUB="145;225;255"
            if [ "$flash" -eq 1 ]; then C_B="255;255;255"
            elif [ "$glow" -eq 1 ]; then C_B="255;220;60"
            else C_B="235;240;250"; fi
            ;;
        *)
            STAGE_NAME="MASTER BALL"
            C_T="150;75;235"; C_H="210;155;255"; C_A="245;85;185"
            C_AC="205;120;255"; C_SUB="255;215;85"
            if [ "$flash" -eq 1 ]; then C_B="255;255;255"
            elif [ "$glow" -eq 1 ]; then C_B="255;120;235"
            else C_B="240;230;255"; fi
            ;;
    esac
}

BALL_LINES=()
render_ball_lines() {
    local stage="$1" frame="$2" cw="$3"
    set_palette "$stage" "$frame"
    local wob="${WOBBLES[$((frame % 8))]}"
    local reg_w=24 lm=$((5 + wob)) rm=$((5 - wob))
    local outer_l=0 outer_r=0
    if [ "$cw" -lt 24 ]; then
        reg_w=14; lm=0; rm=0
    fi
    if [ "$cw" -gt "$reg_w" ]; then
        outer_l=$(( (cw - reg_w) / 2 ))
        outer_r=$(( cw - reg_w - outer_l ))
    fi
    local ol_s="" or_s=""
    repeat_str " " "$outer_l"; ol_s="$RES"
    repeat_str " " "$outer_r"; or_s="$RES"

    local sp1="${ESC}[38;2;255;220;80m"
    local sp2="${ESC}[38;2;${C_AC}m"
    BALL_LINES=()

    local r x top_row bot_row tc bc trgb brgb row_buf left_part right_part pad_tmp
    for r in 0 1 2 3 4 5 6; do
        top_row="${BALL_GRID[$((r * 2))]}"
        bot_row="${BALL_GRID[$((r * 2 + 1))]}"
        row_buf=""
        for x in 0 1 2 3 4 5 6 7 8 9 10 11 12 13; do
            tc="${top_row:$x:1}"
            bc="${bot_row:$x:1}"
            case "$tc" in
                K) trgb="22;24;34" ;;
                T) trgb="$C_T" ;;
                H) trgb="$C_H" ;;
                A) trgb="$C_A" ;;
                W) trgb="244;246;252" ;;
                S) trgb="192;202;218" ;;
                B) trgb="$C_B" ;;
                *) trgb="" ;;
            esac
            case "$bc" in
                K) brgb="22;24;34" ;;
                T) brgb="$C_T" ;;
                H) brgb="$C_H" ;;
                A) brgb="$C_A" ;;
                W) brgb="244;246;252" ;;
                S) brgb="192;202;218" ;;
                B) brgb="$C_B" ;;
                *) brgb="" ;;
            esac
            if [ -z "$trgb" ] && [ -z "$brgb" ]; then
                row_buf="${row_buf} "
            elif [ -n "$trgb" ] && [ -z "$brgb" ]; then
                row_buf="${row_buf}${ESC}[38;2;${trgb}m${B_TOP}${RST}"
            elif [ -z "$trgb" ] && [ -n "$brgb" ]; then
                row_buf="${row_buf}${ESC}[38;2;${brgb}m${B_BOT}${RST}"
            else
                row_buf="${row_buf}${ESC}[38;2;${trgb};48;2;${brgb}m${B_TOP}${RST}"
            fi
        done

        repeat_str " " "$lm"; left_part="$RES"
        if [ "$lm" -ge 3 ]; then
            if { [ "$frame" -eq 1 ] || [ "$frame" -eq 5 ]; } && [ "$r" -eq 1 ]; then
                repeat_str " " $((lm - 2)); pad_tmp="$RES"
                left_part=" ${sp1}${STAR}${RST}${pad_tmp}"
            elif { [ "$frame" -eq 2 ] || [ "$frame" -eq 6 ]; } && [ "$r" -eq 4 ]; then
                repeat_str " " $((lm - 2)); pad_tmp="$RES"
                left_part=" ${sp2}${SPARK}${RST}${pad_tmp}"
            fi
        fi

        repeat_str " " "$rm"; right_part="$RES"
        if [ "$rm" -ge 3 ]; then
            if { [ "$frame" -eq 3 ] || [ "$frame" -eq 5 ]; } && [ "$r" -eq 1 ]; then
                repeat_str " " $((rm - 2)); pad_tmp="$RES"
                right_part="${pad_tmp}${sp1}${STAR}${RST} "
            elif { [ "$frame" -eq 4 ] || [ "$frame" -eq 7 ]; } && [ "$r" -eq 4 ]; then
                repeat_str " " $((rm - 2)); pad_tmp="$RES"
                right_part="${pad_tmp}${sp2}${SPARK}${RST} "
            fi
        fi

        BALL_LINES[$r]="${ol_s}${left_part}${row_buf}${right_part}${or_s}"
    done
}

EXP_BAR=""
render_exp_bar() {
    local pct="$1" bw="$2" col="$3"
    if [ "$pct" -lt 0 ]; then pct=0; fi
    if [ "$pct" -gt 100 ]; then pct=100; fi
    local fill=$(( (pct * bw + 50) / 100 ))
    if [ "$fill" -gt "$bw" ]; then fill="$bw"; fi
    local empty=$(( bw - fill ))
    local f_s="" e_s=""
    repeat_str "$B_FULL" "$fill"; f_s="$RES"
    repeat_str "$B_SHD" "$empty"; e_s="$RES"
    EXP_BAR="${ESC}[38;2;${col}m${f_s}${ESC}[38;2;52;56;70m${e_s}${RST}"
}

export PATH="$HOME/.cargo/bin:$PATH"

if [ "$IS_TERMUX" -eq 1 ]; then
    NEED_PKGS=""
    command -v cargo >/dev/null 2>&1 || NEED_PKGS="$NEED_PKGS rust"
    command -v git >/dev/null 2>&1 || NEED_PKGS="$NEED_PKGS git"
    command -v clang >/dev/null 2>&1 || NEED_PKGS="$NEED_PKGS clang"
    command -v pkg-config >/dev/null 2>&1 || NEED_PKGS="$NEED_PKGS pkg-config"
    if [ -n "$NEED_PKGS" ]; then
        printf '\n  %s%s%s Preparing Termux forge packages:%s%s\n' "$BOLD" "${ESC}[38;2;255;215;70m" "$STAR" "$NEED_PKGS" "$RST"
        pkg update -y >/dev/null 2>&1 || true
        pkg install -y $NEED_PKGS openssl >/dev/null 2>&1 || pkg install -y $NEED_PKGS
    fi
    export CARGO_BUILD_JOBS=2
else
    if ! command -v cargo >/dev/null 2>&1; then
        printf '\n  %s%s%s Rust/Cargo not found — summoning rustup installer...%s\n' "$BOLD" "${ESC}[38;2;255;215;70m" "$STAR" "$RST"
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
        export PATH="$HOME/.cargo/bin:$PATH"
        if [ -f "$HOME/.cargo/env" ]; then
            # shellcheck source=/dev/null
            . "$HOME/.cargo/env"
        fi
    fi
fi

if ! command -v cargo >/dev/null 2>&1; then
    printf '  %sCargo could not be found on PATH. Open a new terminal and re-run.%s\n' "${ESC}[38;2;255;90;90m" "$RST"
    exit 1
fi

export CARGO_TERM_PROGRESS_WHEN="never"
TMP_BASE="${TMPDIR:-/tmp}"
OUT_LOG="$(mktemp "${TMP_BASE}/pokefact_out.XXXXXX")"
ERR_LOG="$(mktemp "${TMP_BASE}/pokefact_err.XXXXXX")"

START_TS="$(date +%s)"
MAX_ATTEMPTS=1
if [ "$IS_TERMUX" -eq 1 ]; then MAX_ATTEMPTS=3; fi

EXIT_CODE=1
COMPILED_COUNT=0
RECENT_0="" RECENT_1="" RECENT_2=""
PHASE_TEXT="SUMMONING FROM GITHUB..."
CURRENT_CRATE="Connecting to github.com/c0zyblaster1/pokefact"
PCT=4
SEEN_FINISH=0
FRAME=0

if [ "$IS_TTY" -eq 1 ]; then
    printf '%s[?1049h%s[?25l%s[2J' "$ESC" "$ESC" "$ESC"
    IN_ALT_SCREEN=1
fi

ATTEMPT=1
while [ "$ATTEMPT" -le "$MAX_ATTEMPTS" ]; do
    : > "$OUT_LOG"
    : > "$ERR_LOG"
    exec 3<"$ERR_LOG"

    if [ "$ATTEMPT" -gt 1 ]; then
        PHASE_TEXT="RETRYING FORGE ($ATTEMPT/$MAX_ATTEMPTS)"
        CURRENT_CRATE="Termux linker recovery — retrying..."
        export CARGO_BUILD_JOBS=1
    fi

    cargo install --git "$REPO_URL" --force --color never >"$OUT_LOG" 2>"$ERR_LOG" &
    CARGO_PID=$!

    while kill -0 "$CARGO_PID" 2>/dev/null; do
        while IFS= read -r -u 3 ln; do
            t="${ln#"${ln%%[![:space:]]*}"}"
            if [ -z "$t" ]; then continue; fi
            case "$t" in
                Updating\ *)
                    PHASE_TEXT="SYNCING POKEDEX ARCHIVE"
                    CURRENT_CRATE="$t"
                    if [ "$PCT" -lt 12 ]; then PCT=12; fi
                    ;;
                Downloading\ *|Downloaded\ *)
                    PHASE_TEXT="DOWNLOADING CRATES"
                    CURRENT_CRATE="$t"
                    if [ "$PCT" -lt 22 ]; then PCT=22; fi
                    ;;
                Compiling\ *)
                    rest="${t#Compiling }"
                    cname="${rest%% *}"
                    cver="${rest#"$cname" }"
                    cver="${cver%% *}"
                    COMPILED_COUNT=$((COMPILED_COUNT + 1))
                    if [ "$cname" = "pokefact" ]; then
                        PHASE_TEXT="FORGING POKEFACT BINARY"
                        if [ "$PCT" -lt 92 ]; then PCT=92; fi
                    else
                        PHASE_TEXT="FORGING DEPENDENCIES"
                        est=$(( 22 + (COMPILED_COUNT * 68) / (COMPILED_COUNT + 45) ))
                        if [ "$est" -gt 90 ]; then est=90; fi
                        if [ "$est" -gt "$PCT" ]; then PCT="$est"; fi
                    fi
                    CURRENT_CRATE="Forging ${cname} ${cver}"
                    RECENT_0="$RECENT_1"
                    RECENT_1="$RECENT_2"
                    RECENT_2="${cname} ${cver}"
                    ;;
                Finished\ *)
                    SEEN_FINISH=1
                    PHASE_TEXT="LOCKING MASTER BALL"
                    CURRENT_CRATE="$t"
                    PCT=97
                    ;;
                Installing\ *|Replacing\ *)
                    PHASE_TEXT="REGISTERING TO PATH"
                    CURRENT_CRATE="$t"
                    PCT=99
                    ;;
            esac
        done

        if [ "$IS_TTY" -eq 1 ]; then
            get_term_size
            box_w=$((TW - 2))
            if [ "$box_w" -gt 82 ]; then box_w=82; fi
            if [ "$box_w" -lt 34 ]; then box_w="$TW"; fi
            inner_w=$((box_w - 2))
            cw=$((inner_w - 2))
            col0=$(( (TW - box_w) / 2 + 1 ))
            if [ "$col0" -lt 1 ]; then col0=1; fi

            if [ "$PCT" -ge 92 ] || [ "$SEEN_FINISH" -eq 1 ]; then stage=3
            elif [ "$PCT" -ge 68 ]; then stage=2
            elif [ "$PCT" -ge 34 ]; then stage=1
            else stage=0; fi

            render_ball_lines "$stage" "$FRAME" "$cw"
            b_fg="${ESC}[38;2;${C_AC}m"
            bv="${b_fg}${VT}${RST}"
            repeat_str "$HZ" "$inner_w"; hbar="$RES"
            top_line="${b_fg}${TL}${hbar}${TR}${RST}"
            sep_line="${b_fg}${ML}${hbar}${MR}${RST}"
            bot_line="${b_fg}${BL}${hbar}${BR}${RST}"

            now_ts="$(date +%s)"
            el=$((now_ts - START_TS))
            printf -v el_str "%02d:%02d" $((el / 60)) $((el % 60))
            lv="$PCT"; if [ "$lv" -lt 1 ]; then lv=1; fi
            tip_idx=$(( (el / 4) % ${#TIPS[@]} ))
            tip="${TIPS[$tip_idx]}"

            ROWS=()
            ROWS+=("$top_line")
            center_str "${STAR}  POKEFACT PRO CONSOLE INSTALLER  ${STAR}" "$cw"
            ROWS+=("${bv} ${ESC}[38;2;255;215;70m${BOLD}${RES}${RST} ${bv}")
            center_str "${STAGE_NAME} | ${PHASE_TEXT} | ${el_str}" "$cw"
            ROWS+=("${bv} ${ESC}[38;2;${C_SUB}m${RES}${RST} ${bv}")
            ROWS+=("$sep_line")
            for r in 0 1 2 3 4 5 6; do
                ROWS+=("${bv} ${BALL_LINES[$r]} ${bv}")
            done
            ROWS+=("$sep_line")

            printf -v lv_lbl "LV.%3d" "$lv"
            printf -v pct_lbl "%3d%%" "$PCT"
            if [ "$cw" -ge 36 ]; then
                bar_w=$((cw - 21))
                render_exp_bar "$PCT" "$bar_w" "$C_AC"
                printf -v cr_lbl " (%3d cr)" "$COMPILED_COUNT"
                bar_row="${ESC}[38;2;255;220;85m${BOLD}${lv_lbl}${RST} ${EXP_BAR} ${b_fg}${BOLD}${pct_lbl}${RST}${ESC}[38;2;165;180;205m${cr_lbl}${RST}"
            else
                bar_w=$((cw - 12))
                if [ "$bar_w" -lt 4 ]; then bar_w=4; fi
                render_exp_bar "$PCT" "$bar_w" "$C_AC"
                bar_row="${ESC}[38;2;255;220;85m${BOLD}${lv_lbl}${RST} ${EXP_BAR} ${b_fg}${BOLD}${pct_lbl}${RST}"
            fi
            ROWS+=("${bv} ${bar_row} ${bv}")

            sp="${SPINNERS[$((FRAME % 4))]}"
            pad_right "${TRI} [${sp}] ${CURRENT_CRATE}" "$cw"
            ROWS+=("${bv} ${ESC}[38;2;120;240;255m${BOLD}${RES}${RST} ${bv}")

            if [ "$TH" -ge 22 ]; then
                ROWS+=("$sep_line")
                if [ "$TH" -ge 26 ]; then
                    for item in "$RECENT_0" "$RECENT_1"; do
                        if [ -n "$item" ]; then pad_right "  ${DOT} Compiled ${item}" "$cw"
                        else pad_right "  ${DOT} Waiting for Cargo forge..." "$cw"; fi
                        ROWS+=("${bv} ${ESC}[38;2;125;140;165m${RES}${RST} ${bv}")
                    done
                    if [ -n "$RECENT_2" ]; then pad_right "  ${DOT} Compiled ${RECENT_2}" "$cw"
                    else pad_right "  ${DOT} Waiting for Cargo forge..." "$cw"; fi
                    ROWS+=("${bv} ${ESC}[38;2;130;240;165m${RES}${RST} ${bv}")
                else
                    if [ -n "$RECENT_1" ]; then pad_right "  ${DOT} Compiled ${RECENT_1}" "$cw"
                    else pad_right "  ${DOT} Waiting for Cargo forge..." "$cw"; fi
                    ROWS+=("${bv} ${ESC}[38;2;125;140;165m${RES}${RST} ${bv}")
                    if [ -n "$RECENT_2" ]; then pad_right "  ${DOT} Compiled ${RECENT_2}" "$cw"
                    else pad_right "  ${DOT} Waiting for Cargo forge..." "$cw"; fi
                    ROWS+=("${bv} ${ESC}[38;2;130;240;165m${RES}${RST} ${bv}")
                fi
            fi

            ROWS+=("$sep_line")
            center_str "$tip" "$cw"
            ROWS+=("${bv} ${ESC}[38;2;180;205;235m${RES}${RST} ${bv}")
            ROWS+=("$bot_line")

            n_rows="${#ROWS[@]}"
            row0=$(( (TH - n_rows) / 2 + 1 ))
            if [ "$row0" -lt 1 ]; then row0=1; fi

            fbuf="${ESC}[?2026h"
            ri=0
            while [ "$ri" -lt "$n_rows" ]; do
                r1=$((row0 + ri))
                if [ "$r1" -le "$TH" ]; then
                    fbuf="${fbuf}${ESC}[${r1};${col0}H${ROWS[$ri]}"
                fi
                ri=$((ri + 1))
            done
            fbuf="${fbuf}${ESC}[?2026l"
            printf '%s' "$fbuf"
        fi

        FRAME=$(( (FRAME + 1) % 8 ))
        sleep 0.12 2>/dev/null || sleep 1
    done

    wait "$CARGO_PID"
    EXIT_CODE=$?
    CARGO_PID=""
    exec 3<&-

    if [ "$EXIT_CODE" -eq 0 ]; then
        break
    fi

    if [ "$IS_TERMUX" -eq 1 ] && [ "$ATTEMPT" -lt "$MAX_ATTEMPTS" ]; then
        if grep -qiE 'abort|signal: 9|linker|killed' "$ERR_LOG" 2>/dev/null; then
            ATTEMPT=$((ATTEMPT + 1))
            sleep 1
            continue
        fi
    fi
    break
done

if [ "$IN_ALT_SCREEN" -eq 1 ]; then
    printf '%s[?25h%s[?1049l%s' "$ESC" "$ESC" "$RST"
    IN_ALT_SCREEN=0
fi

END_TS="$(date +%s)"
TOTAL_SEC=$((END_TS - START_TS))

if [ "$EXIT_CODE" -eq 0 ]; then
    if [ "$IS_TERMUX" -eq 1 ] && [ -x "$HOME/.cargo/bin/pokefact" ] && [ -d "${PREFIX}/bin" ]; then
        ln -sf "$HOME/.cargo/bin/pokefact" "${PREFIX}/bin/pokefact" 2>/dev/null || true
    fi
    for rc in "$HOME/.bashrc" "$HOME/.zshrc"; do
        if [ -f "$rc" ] && ! grep -q '\.cargo/bin' "$rc" 2>/dev/null; then
            printf '\nexport PATH="$HOME/.cargo/bin:$PATH"\n' >> "$rc"
        fi
    done

    get_term_size
    box_w=$((TW - 2))
    if [ "$box_w" -gt 78 ]; then box_w=78; fi
    if [ "$box_w" -lt 36 ]; then box_w="$TW"; fi
    inner_w=$((box_w - 2))
    cw=$((inner_w - 2))
    mg_n=$(( (TW - box_w) / 2 ))
    if [ "$mg_n" -lt 1 ]; then mg_n=0; fi
    repeat_str " " "$mg_n"; mg="$RES"
    g_fg="${ESC}[38;2;255;215;70m"
    bv="${g_fg}${VT}${RST}"
    repeat_str "$HZ" "$inner_w"; hbar="$RES"
    render_ball_lines 3 5 "$cw"

    printf '\n'
    printf '%s%s%s%s%s%s\n' "$mg" "$g_fg" "$TL" "$hbar" "$TR" "$RST"
    center_str "${STAR}  GOTCHA! POKEFACT WAS CAUGHT!  ${STAR}" "$cw"
    printf '%s%s %s%s%s%s %s\n' "$mg" "$bv" "${ESC}[38;2;95;245;135m" "$BOLD" "$RES" "$RST" "$bv"
    center_str "MASTER BALL LOCKED | Forged ${COMPILED_COUNT} crates in ${TOTAL_SEC}s" "$cw"
    printf '%s%s %s%s%s %s\n' "$mg" "$bv" "${ESC}[38;2;205;135;255m" "$RES" "$RST" "$bv"
    printf '%s%s%s%s%s%s\n' "$mg" "$g_fg" "$ML" "$hbar" "$MR" "$RST"
    for r in 0 1 2 3 4 5 6; do
        printf '%s%s %s %s\n' "$mg" "$bv" "${BALL_LINES[$r]}" "$bv"
    done
    printf '%s%s%s%s%s%s\n' "$mg" "$g_fg" "$ML" "$hbar" "$MR" "$RST"
    center_str "READY FOR ACTION — TRY THESE COMMANDS:" "$cw"
    printf '%s%s %s%s%s%s %s\n' "$mg" "$bv" "${ESC}[38;2;120;240;255m" "$BOLD" "$RES" "$RST" "$bv"
    center_str "pokefact gengar -a  |  pokefact --showcase mewtwo" "$cw"
    printf '%s%s %s%s%s %s\n' "$mg" "$bv" "${ESC}[38;2;230;235;245m" "$RES" "$RST" "$bv"
    center_str "pokefact --battle charizard  |  pokefact --tower" "$cw"
    printf '%s%s %s%s%s %s\n' "$mg" "$bv" "${ESC}[38;2;255;215;110m" "$RES" "$RST" "$bv"
    center_str "pokefact charizard --vs gengar --animate  |  --bgm" "$cw"
    printf '%s%s %s%s%s %s\n' "$mg" "$bv" "${ESC}[38;2;255;145;225m" "$RES" "$RST" "$bv"
    printf '%s%s%s%s%s%s\n\n' "$mg" "$g_fg" "$BL" "$hbar" "$BR" "$RST"
else
    printf '\n  %s%s%s POKEFACT BROKE FREE! (Build failed with exit code %s)%s\n' "$BOLD" "${ESC}[38;2;255;85;85m" "$STAR" "$EXIT_CODE" "$RST"
    printf '  %sLast Cargo output:%s\n\n' "${ESC}[38;2;255;215;110m" "$RST"
    if [ -s "$ERR_LOG" ]; then
        tail -n 40 "$ERR_LOG" | sed 's/^/  /'
    fi
    if [ -s "$OUT_LOG" ]; then
        tail -n 15 "$OUT_LOG" | sed 's/^/  /'
    fi
    if [ "$IS_TERMUX" -eq 1 ]; then
        printf '\n  %sTermux tip: try running `pkg update -y && pkg upgrade -y` then re-run this installer.%s\n' "${ESC}[38;2;165;195;225m" "$RST"
    fi
    printf '\n'
fi

exit "$EXIT_CODE"
