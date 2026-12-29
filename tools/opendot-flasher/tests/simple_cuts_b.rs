mod simple_common;

use simple_common::cuts::{Write, goes_back, goes_on};
use simple_common::{Cut, Phase};

fn boot_b() -> Write {
    Write {
        phase: Phase::BootB,
        next: Phase::Record1,
        command: "flash write boot_b",
        tear: "boot_b",
    }
}

#[test]
fn a_cable_cut_in_the_write_of_boot_b_goes_on() {
    goes_on(boot_b(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_boot_b_goes_on() {
    goes_on(boot_b(), Cut::Power);
}

#[test]
fn a_cable_cut_in_the_write_of_boot_b_goes_back() {
    goes_back(boot_b(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_boot_b_goes_back() {
    goes_back(boot_b(), Cut::Power);
}

fn first_record() -> Write {
    Write {
        phase: Phase::Record1,
        next: Phase::SystemA,
        command: "flash write cache",
        tear: "cache",
    }
}

#[test]
fn a_cable_cut_in_the_write_of_first_record_goes_on() {
    goes_on(first_record(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_first_record_goes_on() {
    goes_on(first_record(), Cut::Power);
}

#[test]
fn a_cable_cut_in_the_write_of_first_record_goes_back() {
    goes_back(first_record(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_first_record_goes_back() {
    goes_back(first_record(), Cut::Power);
}

fn system_a() -> Write {
    Write {
        phase: Phase::SystemA,
        next: Phase::BootA,
        command: "flash write system_a",
        tear: "system_a",
    }
}

#[test]
fn a_cable_cut_in_the_write_of_system_a_goes_on() {
    goes_on(system_a(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_system_a_goes_on() {
    goes_on(system_a(), Cut::Power);
}

#[test]
fn a_cable_cut_in_the_write_of_system_a_goes_back() {
    goes_back(system_a(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_system_a_goes_back() {
    goes_back(system_a(), Cut::Power);
}
