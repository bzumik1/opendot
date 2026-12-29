mod simple_common;

use simple_common::cuts::{Write, goes_back, goes_on};
use simple_common::{Cut, Phase};

fn boot_a() -> Write {
    Write {
        phase: Phase::BootA,
        next: Phase::Record2,
        command: "flash write boot_a",
        tear: "boot_a",
    }
}

#[test]
fn a_cable_cut_in_the_write_of_boot_a_goes_on() {
    goes_on(boot_a(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_boot_a_goes_on() {
    goes_on(boot_a(), Cut::Power);
}

#[test]
fn a_cable_cut_in_the_write_of_boot_a_goes_back() {
    goes_back(boot_a(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_boot_a_goes_back() {
    goes_back(boot_a(), Cut::Power);
}

fn second_record() -> Write {
    Write {
        phase: Phase::Record2,
        next: Phase::VerifyAll,
        command: "flash write cache",
        tear: "cache",
    }
}

#[test]
fn a_cable_cut_in_the_write_of_second_record_goes_on() {
    goes_on(second_record(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_second_record_goes_on() {
    goes_on(second_record(), Cut::Power);
}

#[test]
fn a_cable_cut_in_the_write_of_second_record_goes_back() {
    goes_back(second_record(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_second_record_goes_back() {
    goes_back(second_record(), Cut::Power);
}

fn uboot_pair() -> Write {
    Write {
        phase: Phase::Pair,
        next: Phase::VerifyPair,
        command: "flash write-pair",
        tear: "uboot_b",
    }
}

#[test]
fn a_cable_cut_in_the_write_of_uboot_pair_goes_on() {
    goes_on(uboot_pair(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_uboot_pair_goes_on() {
    goes_on(uboot_pair(), Cut::Power);
}

#[test]
fn a_cable_cut_in_the_write_of_uboot_pair_goes_back() {
    goes_back(uboot_pair(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_uboot_pair_goes_back() {
    goes_back(uboot_pair(), Cut::Power);
}
