"""Build the compact two-level paged shanten lookup table from first principles."""

import argparse
from itertools import product
from pathlib import Path
import struct


GROUP_COUNTS = 5
ROW_SIZE = GROUP_COUNTS * 2
MAX_HAND_SIZE = 14
INVALID_KEY = 255
INF = MAX_HAND_SIZE + 1

SUIT_PROFILES = 126
HONOR_PROFILES = 55
MERGED_PROFILES = 180
SANMA_MAN_DIGITS = 2
SANMA_MAN_PROFILES = 10

SUIT_HI_DIGITS = 6
SUIT_LO_DIGITS = 3
SUIT_PAGES = 1024

HONOR_HI_DIGITS = 5
HONOR_LO_DIGITS = 2
HONOR_PAGES = 105


def build_suit_automaton(digits, allow_sequences):
    """Build exact rank-by-rank DP states for a single suit (0..=4 per rank, sum <= 14).

    A distance row has 10 bytes:
      - [0..5]: minimum tiles needed to form 0..=4 melds without a pair
      - [5..10]: minimum tiles needed to form 0..=4 melds with one pair
    Target counts are capped at 4 copies per tile type.
    """
    carries = [(a, b) for a in range(5) for b in range(5 - a)] if allow_sequences else [(0, 0)]
    carry_id = {pair: idx for idx, pair in enumerate(carries)}
    num_carries = len(carries)

    def build_moves(can_start_seq):
        moves = [[] for _ in range(num_carries)]
        max_seq = 4 if can_start_seq else 0
        for cid, (s2, s1) in enumerate(carries):
            base = s2 + s1
            for s0 in range(min(max_seq, 4 - base) + 1):
                rem = 4 - base - s0
                ncid = carry_id[(s1, s0)]
                for triplet in (0, 1):
                    if 3 * triplet > rem:
                        continue
                    for pair in (0, 1):
                        target = base + s0 + 3 * triplet + 2 * pair
                        if target <= 4 and s0 + triplet <= 4:
                            moves[cid].append((ncid, s0 + triplet, pair, target))
        return moves

    moves_seq = build_moves(True) if allow_sequences else build_moves(False)
    moves_end = build_moves(False)

    def advance(state, held, moves):
        nxt = [INF] * (num_carries * ROW_SIZE)
        for cid in range(num_carries):
            in_base = cid * ROW_SIZE
            row = state[in_base : in_base + ROW_SIZE]
            if min(row) >= INF:
                continue
            for ncid, dg, dp, target in moves[cid]:
                cost = target - held if target > held else 0
                out_base = ncid * ROW_SIZE
                if dp == 0:
                    for g in range(GROUP_COUNTS - dg):
                        val = row[g] + cost
                        if val < nxt[out_base + g + dg]:
                            nxt[out_base + g + dg] = val
                        val = row[GROUP_COUNTS + g] + cost
                        if val < nxt[out_base + GROUP_COUNTS + g + dg]:
                            nxt[out_base + GROUP_COUNTS + g + dg] = val
                else:
                    for g in range(GROUP_COUNTS - dg):
                        val = row[g] + cost
                        if val < nxt[out_base + GROUP_COUNTS + g + dg]:
                            nxt[out_base + GROUP_COUNTS + g + dg] = val
        return tuple(nxt)

    init = [INF] * (num_carries * ROW_SIZE)
    init[0] = 0
    states = [tuple(init)]
    min_sums = [0]
    transitions = []

    for rank in range(digits):
        moves = moves_seq if (allow_sequences and rank <= digits - 3) else moves_end
        next_states = []
        next_ids = {}
        next_min_sums = []
        layer = []
        for sid, state in enumerate(states):
            min_sum = min_sums[sid]
            edges = []
            for held in range(5):
                if min_sum + held > MAX_HAND_SIZE:
                    edges.append(-1)
                    continue
                next_state = advance(state, held, moves)
                if rank == digits - 1:
                    next_state = next_state[:ROW_SIZE]
                nid = next_ids.get(next_state)
                if nid is None:
                    nid = len(next_states)
                    next_ids[next_state] = nid
                    next_states.append(next_state)
                    next_min_sums.append(min_sum + held)
                elif min_sum + held < next_min_sums[nid]:
                    next_min_sums[nid] = min_sum + held
                edges.append(nid)
            layer.append(edges)
        transitions.append(layer)
        states = next_states
        min_sums = next_min_sums

    profiles = [bytes(row) for row in states]
    return transitions, profiles


def build_paged_keys(transitions, hi_digits, lo_digits, dir_elem_bytes, expected_pages):
    """Pack a base-5 key table as (page_directory, deduplicated_pages)."""
    page_size = 5**lo_digits
    invalid_page = bytes([INVALID_KEY]) * page_size
    lo_tuples = [(counts, sum(counts)) for counts in product(range(5), repeat=lo_digits)]

    page_cache = {}
    unique_pages = {}
    directory = bytearray()
    dir_fmt = "<B" if dir_elem_bytes == 1 else "<H"

    for hi_counts in product(range(5), repeat=hi_digits):
        hi_sum = sum(hi_counts)
        if hi_sum > MAX_HAND_SIZE:
            page = invalid_page
        else:
            sid = 0
            for rank, held in enumerate(hi_counts):
                sid = transitions[rank][sid][held]
            cache_key = (sid, hi_sum)
            page = page_cache.get(cache_key)
            if page is None:
                buf = bytearray([INVALID_KEY]) * page_size
                for idx, (lo_counts, lo_sum) in enumerate(lo_tuples):
                    if hi_sum + lo_sum <= MAX_HAND_SIZE:
                        cur = sid
                        for offset, held in enumerate(lo_counts):
                            cur = transitions[hi_digits + offset][cur][held]
                        buf[idx] = cur
                page = bytes(buf)
                page_cache[cache_key] = page
        page_id = unique_pages.setdefault(page, len(unique_pages))
        directory.extend(struct.pack(dir_fmt, page_id))

    if len(unique_pages) != expected_pages:
        raise ValueError(f"Expected {expected_pages} pages, got {len(unique_pages)}")

    return bytes(directory), b"".join(unique_pages)


def pair_distance(left, right, groups):
    """Combine two rows with exactly one pair across the two sides."""
    return min(
        INVALID_KEY,
        min(
            min(
                left[GROUP_COUNTS + i] + right[groups - i],
                left[i] + right[GROUP_COUNTS + groups - i],
            )
            for i in range(groups + 1)
        ),
    )


def merge_rows(left, right):
    unpaired = [
        min(INVALID_KEY, min(left[i] + right[groups - i] for i in range(groups + 1)))
        for groups in range(GROUP_COUNTS)
    ]
    paired = [pair_distance(left, right, groups) for groups in range(GROUP_COUNTS)]
    return bytes(unpaired + paired)


def merge_profiles(left, right, expected_profiles):
    profiles = {}
    keys = bytearray()
    for first, second in product(left, right):
        merged = merge_rows(first, second)
        keys.append(profiles.setdefault(merged, len(profiles)))
    if len(profiles) != expected_profiles:
        raise ValueError(f"Expected {expected_profiles} merged profiles, got {len(profiles)}")
    return bytes(keys), list(profiles)


def build_lookup():
    suit_trans, suits = build_suit_automaton(SUIT_HI_DIGITS + SUIT_LO_DIGITS, True)
    if len(suits) != SUIT_PROFILES:
        raise ValueError(f"Expected {SUIT_PROFILES} suit profiles, got {len(suits)}")

    honor_trans, honors = build_suit_automaton(HONOR_HI_DIGITS + HONOR_LO_DIGITS, False)
    if len(honors) != HONOR_PROFILES:
        raise ValueError(f"Expected {HONOR_PROFILES} honor profiles, got {len(honors)}")

    suit_dir, suit_pages = build_paged_keys(
        suit_trans, SUIT_HI_DIGITS, SUIT_LO_DIGITS, 2, SUIT_PAGES
    )
    honor_dir, honor_pages = build_paged_keys(
        honor_trans, HONOR_HI_DIGITS, HONOR_LO_DIGITS, 1, HONOR_PAGES
    )
    two_keys, two = merge_profiles(suits, suits, MERGED_PROFILES)
    three_keys, three = merge_profiles(two, suits, MERGED_PROFILES)
    if two != three:
        raise ValueError("Two-suit profiles must match three-suit profiles for Sanma reuse")

    final_distances = bytes(
        pair_distance(numbers, honor, groups)
        for numbers, honor in product(three, honors)
        for groups in range(GROUP_COUNTS)
    )

    sanma_man_trans, sanma_man = build_suit_automaton(SANMA_MAN_DIGITS, False)
    if len(sanma_man) != SANMA_MAN_PROFILES:
        raise ValueError(
            f"Expected {SANMA_MAN_PROFILES} Sanma man profiles, got {len(sanma_man)}"
        )
    sanma_man_keys = bytes(
        sanma_man_trans[1][sanma_man_trans[0][0][c1]][c9]
        for c1 in range(5)
        for c9 in range(5)
    )
    honor_id = {row: idx for idx, row in enumerate(honors)}
    sanma_nonseq_keys = bytearray()
    for man_row, honor_row in product(sanma_man, honors):
        merged = merge_rows(man_row, honor_row)
        idx = honor_id.get(merged)
        if idx is None:
            raise ValueError("Merged Sanma non-sequence profile missing from honor profiles")
        sanma_nonseq_keys.append(idx)

    return b"".join(
        (
            suit_dir,
            suit_pages,
            honor_dir,
            honor_pages,
            two_keys,
            three_keys,
            final_distances,
            sanma_man_keys,
            bytes(sanma_nonseq_keys),
        )
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Verify the checked-in lookup")
    args = parser.parse_args()
    data = Path(__file__).resolve().parents[1] / "data"
    output = data / "shanten_lookup.bin"
    lookup = build_lookup()
    if args.check:
        if not output.exists() or output.read_bytes() != lookup:
            parser.exit(1, f"{output.name} is outdated. Run this script to regenerate it.\n")
    else:
        output.write_bytes(lookup)
    print(f"{output.name}: {len(lookup):,} bytes")


if __name__ == "__main__":
    main()
