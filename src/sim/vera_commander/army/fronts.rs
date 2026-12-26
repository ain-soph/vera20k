//! Independent objectives and assembly positions chosen before either attack departs.
use super::*;
use crate::sim::commander_state::FrontOrder;

fn losing(odds: i64, threshold: i64) -> bool {
    odds * threshold < 10_000
}

#[cfg(all(test, tests_sim_commander))]
#[test]
fn two_fronts_use_army_retreat_threshold() {
    assert!(!losing(150, 170));
    assert!(losing(50, 170));
}

fn viable(group: &[&Own], profiles: &Profiles, tuning: &BrainTuning, defenders: &Force) -> bool {
    let force = force_of(group, profiles);
    group.len() >= 6
        && force.value >= i64::from(tuning.min_attack_value).max(4000)
        && (defenders.is_empty()
            || ratio(&force, defenders, profiles) >= i64::from(tuning.attack_percent))
}

#[allow(
    clippy::too_many_arguments,
    reason = "two fronts use the same survey and army budget"
)]
fn plan(
    sim: &Simulation,
    view: &View,
    memory: &Memory,
    profiles: &Profiles,
    tuning: &BrainTuning,
    state: &ArmyState,
    main: &[&Own],
) -> Vec<FrontOrder> {
    if main.len() < 16 || state.mode != Mode::Gather || view.frame < state.front_retry {
        return vec![];
    }
    let guard = keep_guard(view, profiles, tuning, state, main);
    let mut available: Vec<_> = main
        .iter()
        .copied()
        .filter(|u| {
            u.kind == Kind::Vehicle
                && !guard.contains(&u.id)
                && !u.docked
                && !u.deployed
                && profiles.get(u.type_id).is_some_and(|p| {
                    p.speed >= 5 && p.rate_vs_buildings() > 0 && !p.flies && !p.parasite
                })
        })
        .collect();
    if available.len() < 14 {
        return vec![];
    }
    let mut sites = Vec::new();
    for (&id, obj) in memory.objects.iter() {
        if !obj.building
            || obj.lost
            || state.unreachable.contains(&id)
            || state.avoid.iter().any(|&(bad, _)| bad == id)
        {
            continue;
        }
        let Some(p) = profiles.get(obj.type_id) else {
            continue;
        };
        if !p.refinery && !p.construction_yard && p.factory.is_none() && p.power <= 0 {
            continue;
        }
        let defenders = enemy_near(memory, profiles, obj.cell, 12, true);
        let active_mine = p.refinery
            && view.contacts().any(|e| {
                e.owner == obj.owner
                    && e.kind == Kind::Harvester
                    && distance_sq(e.cell, obj.cell) <= 14 * 14
            });
        let worth = building_worth(profiles, obj.type_id)
            + if active_mine {
                2200
            } else if p.refinery {
                500
            } else {
                0
            };
        let distance = i64::from(isqrt(distance_sq(obj.cell, view.base_center)));
        let score = worth * 10000 / (1000 + defenders.value) / (20 + distance);
        sites.push((std::cmp::Reverse(score), id, obj.cell, defenders));
    }
    sites.sort_by_key(|t| (t.0, t.1));
    let mut plans: Vec<FrontOrder> = vec![];
    let budget = available.len() / 2;
    for (_, target, goal, defenders) in sites.into_iter().take(16) {
        if plans.iter().any(|p| distance_sq(p.goal, goal) < 20 * 20) {
            continue;
        }
        let from = view.base_center;
        if distance_sq(from, goal) < 24 * 24 {
            continue;
        }
        let mut chosen = None;
        for side in if plans.is_empty() {
            [-12, 12, -8, 8]
        } else {
            [12, -12, 8, -8]
        } {
            let raw = sideways(toward(goal, from, 19), from, goal, side);
            let Some(stage) = reachable_near(sim, MovementZone::Normal, from, raw, 3) else {
                continue;
            };
            if plans.iter().any(|p| distance_sq(p.stage, stage) < 18 * 18)
                || !enemy_near(memory, profiles, stage, 12, true).is_empty()
                || !defenses_on_way(memory, profiles, from, stage, 9).is_empty()
                || view.contacts().any(|e| {
                    profiles.get(e.type_id).is_some_and(|p| {
                        p.ground_range > 0
                            && distance_sq(e.cell, stage)
                                <= (p.ground_range.clamp(1, 64) + 5).pow(2)
                    })
                })
            {
                continue;
            }
            let mut group: Vec<_> = available
                .iter()
                .copied()
                .filter(|u| {
                    unit_reaches(sim, profiles, u, stage, 1)
                        && unit_reaches(sim, profiles, u, goal, 4)
                })
                .collect();
            group.sort_by_key(|u| (distance_sq(u.cell, stage), u.id));
            group.truncate(budget);
            if viable(&group, profiles, tuning, &defenders) {
                chosen = Some(FrontOrder {
                    target,
                    goal,
                    stage,
                    units: group.iter().map(|u| u.id).collect(),
                    since: view.frame,
                    launch: None,
                });
                break;
            }
        }
        if let Some(p) = chosen {
            available.retain(|u| !p.units.contains(&u.id));
            plans.push(p);
            if plans.len() == 2 {
                return plans;
            }
        }
    }
    Vec::new()
}

#[allow(
    clippy::too_many_arguments,
    reason = "reserve both attack groups before ordinary wave selection"
)]
pub(super) fn direct(
    sim: &Simulation,
    view: &View,
    memory: &Memory,
    profiles: &Profiles,
    tuning: &BrainTuning,
    state: &mut ArmyState,
    orders: &mut Orders<'_>,
    main: &mut Vec<&Own>,
    alarm: bool,
) {
    if alarm
        || !tuning.next_gen
        || !tuning.multi_tactics
        || tuning.turtle
        || state.mode == Mode::Retreat
    {
        state.fronts.clear();
        return;
    }
    let mut plans = std::mem::take(&mut state.fronts);
    if plans.is_empty() {
        plans = plan(sim, view, memory, profiles, tuning, state, main);
        if plans.is_empty() {
            return;
        }
    }
    let staging = plans.iter().any(|p| p.launch.is_none());
    let mut ready = true;
    let mut active = vec![];
    for p in plans {
        let units: Vec<_> = main
            .iter()
            .copied()
            .filter(|u| p.units.contains(&u.id) && !orders.held(u.id))
            .collect();
        let age = view.frame.saturating_sub(p.since);
        let center = centroid(&units).unwrap_or(p.stage);
        let opposition = enemy_near(memory, profiles, center, 10, true);
        let outmatched = !opposition.is_empty()
            && losing(
                ratio(&force_of(&units, profiles), &opposition, profiles),
                i64::from(tuning.retreat_percent),
            );
        if !memory
            .objects
            .get(&p.target)
            .is_some_and(|o| o.cell == p.goal && !o.lost)
            || units.len() < 4
            || units.len() * 2 < p.units.len()
            || (staging
                && !viable(
                    &units,
                    profiles,
                    tuning,
                    &enemy_near(memory, profiles, p.goal, 12, true),
                ))
            || outmatched
            || age > 3600
            || (staging && age > 1200)
        {
            orders.move_to(state, &units, state.rally);
            for u in &units {
                orders.hold(u.id);
            }
            main.retain(|u| !p.units.contains(&u.id));
            continue;
        }
        ready &= units
            .iter()
            .filter(|u| distance_sq(u.cell, p.stage) <= 36)
            .count()
            * 4
            >= p.units.len() * 3;

        active.push(p);
    }
    if active.is_empty() || (staging && active.len() != 2) {
        for p in &active {
            let recalled: Vec<_> = main
                .iter()
                .copied()
                .filter(|u| p.units.contains(&u.id))
                .collect();
            orders.move_to(state, &recalled, state.rally);
            for u in &recalled {
                orders.hold(u.id);
            }
            main.retain(|u| !p.units.contains(&u.id));
        }
        state.front_retry = view.frame.saturating_add(900);
        return;
    }
    if staging && ready {
        for p in &mut active {
            p.launch = Some(view.frame);
        }
    }
    for p in &active {
        let units: Vec<_> = main
            .iter()
            .copied()
            .filter(|u| p.units.contains(&u.id))
            .collect();
        if p.launch.is_none() {
            orders.move_to(state, &units, p.stage);
        } else if let Some(e) = view.contact(p.target)
            && distance_sq(centroid(&units).unwrap_or(p.stage), p.goal) <= 8 * 8
        {
            orders.attack(state, &units, e);
        } else {
            orders.attack_move(state, &units, p.goal);
        }
        for u in units {
            orders.hold(u.id);
        }
        main.retain(|u| !p.units.contains(&u.id));
    }
    state.fronts = active;
}
