//! What the working indicator says while no tool runs and `tui.indicator_text` is empty.

/// Ticks a phrase stays: about eight seconds.
const DWELL: u64 = 240;
/// How far apart in the list two phrases that follow each other are. It shares no factor with
/// the length of the list, so every phrase is shown before one comes back.
const STRIDE: u64 = 89;

/// The phrase of a run at tick `tick`, and the tick since it came up. `seed` differs from run to
/// run and says where in the list the run begins.
pub(super) fn at(seed: u64, tick: u64) -> (&'static str, u64) {
    let count = PHRASES.len() as u64;
    let index = (seed % count + (tick / DWELL) % count * STRIDE) % count;
    (PHRASES[index as usize], tick % DWELL)
}

#[rustfmt::skip]
const PHRASES: &[&str] = &[
    // Thinking hard
    "Working", "Pondering", "Musing", "Mulling it over", "Ruminating", "Contemplating", "Cogitating",
    "Deliberating", "Philosophising", "Daydreaming", "Scheming", "Plotting", "Hypothesising",
    "Speculating", "Puzzling", "Deducing", "Reasoning", "Overthinking", "Brainstorming",
    "Connecting the dots", "Squinting at it", "Stroking chin", "Scratching head",
    // Machine room
    "Hashing", "Mining", "Compiling thoughts", "Crunching", "Computing", "Number crunching",
    "Defragmenting", "Overclocking", "Bit twiddling", "Untangling pointers", "Chasing pointers",
    "Reticulating splines", "Warming the cache", "Feeding the hamsters", "Spinning up",
    "Reversing the polarity", "Rerouting power", "Charging the lasers", "Aligning the bits",
    "Herding electrons", "Counting to infinity", "Dividing by zero", "Inverting trees",
    "Balancing brackets", "Hunting semicolons", "Bribing the compiler", "Consulting the oracle",
    "Asking the rubber duck", "Blaming the cache", "Reading the manual", "Exiting vim",
    "Refilling the tokens", "Greasing the gears", "Tightening bolts", "Turning it off and on",
    // Kitchen
    "Cooking", "Baking", "Brewing", "Simmering", "Marinating", "Percolating", "Fermenting",
    "Caramelising", "Whisking", "Kneading", "Sautéing", "Seasoning", "Stirring the pot", "Proofing",
    "Steeping", "Letting it cook", "Adding a pinch of salt", "Flipping pancakes", "Buttering toast",
    // Workshop
    "Tinkering", "Forging", "Hammering", "Sculpting", "Whittling", "Weaving", "Knitting", "Stitching",
    "Polishing", "Sanding the edges", "Assembling", "Crafting", "Chiselling", "Welding", "Smelting",
    "Duct taping", "Measuring twice", "Excavating", "Digging",
    // Magic
    "Conjuring", "Summoning", "Enchanting", "Transmuting", "Divining", "Channelling", "Levitating",
    "Casting spells", "Reading tea leaves", "Shuffling the tarot", "Waking the dragon",
    "Waving a wand", "Rolling for initiative", "Rolling a natural 20",
    // On the move
    "Wandering", "Meandering", "Moseying", "Sauntering", "Galloping", "Scurrying", "Zooming",
    "Orbiting", "Hovering", "Spelunking", "Navigating", "Surfing", "Moonwalking", "Cartwheeling",
    "Taking the scenic route", "Going down the rabbit hole",
    // Animals and plants
    "Herding cats", "Wrangling", "Burrowing", "Nesting", "Hatching", "Sprouting", "Germinating",
    "Photosynthesising", "Pollinating", "Foraging", "Beavering away", "Ferreting", "Purring",
    "Chasing squirrels", "Teaching fish to climb",
    // Plain silly
    "Discombobulating", "Recombobulating", "Flabbergasting", "Bamboozling", "Flummoxing",
    "Finagling", "Hornswoggling", "Skedaddling", "Lollygagging", "Dillydallying", "Shenaniganing",
    "Kerfuffling", "Hullabalooing", "Razzle-dazzling", "Jazzercising", "Vibing", "Noodling",
    "Doodling", "Boogieing", "Shimmying", "Wibbling", "Wobbling", "Bloviating", "Tomfoolering",
    "Doing the thing", "Pressing buttons", "Winging it", "Looking busy", "Stalling for time",
    "Pretending to know", "Making it up", "Hold my coffee", "Nearly there, probably",
];

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_phrase_is_shown_before_one_comes_back() {
        let shown: HashSet<&str> = (0..PHRASES.len() as u64)
            .map(|turn| at(1_798_722_134_191, turn * DWELL).0)
            .collect();
        assert_eq!(shown.len(), PHRASES.len());
    }

    #[test]
    fn a_phrase_stays_for_its_time_and_runs_begin_at_different_ones() {
        let (first, _) = at(7, 0);
        assert_eq!(at(7, DWELL - 1), (first, DWELL - 1));
        assert_ne!(at(7, DWELL).0, first);
        assert_ne!(at(8, 0).0, first);
        // Neither end of the numbers is out of range.
        at(u64::MAX, u64::MAX);
    }
}
