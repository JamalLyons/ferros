use super::*;
use crate::values::pretty::tests::with_mock_memory;

#[test]
fn hash_walk_rejects_missing_occupied_buckets()
{
    let control = Address::new(0x1000);
    // Both empty (`0xff`) and deleted (`0x80`) control bytes share the high bit.
    for controls in [[0xff; 4], [0x80; 4], [0xff, 0x80, 0xff, 0x80]] {
        with_mock_memory(control, controls, |ty, formatter| {
            let table = HashTable {
                control,
                buckets: 4,
                stride: 1,
                key: Slot { ty, offset: 0, size: 1 },
                value: None,
            };
            let error = table
                .visit(1, formatter, &mut |_, _| panic!("all buckets are empty or deleted"))
                .unwrap_err();
            assert_eq!(error, "hash table has fewer occupied buckets than its count");
        });
    }
}

#[test]
fn btree_walk_rejects_invalid_node_lengths_and_cycles()
{
    let node = Address::new(0x1000);
    for (len, reason) in [(2, "invalid B-tree node length"), (1, "null or repeated B-tree node")] {
        let mut bytes = vec![len, 0];
        bytes.extend(node.value().to_le_bytes());
        with_mock_memory(node, bytes, |ty, formatter| {
            let pointer = Slot { ty, offset: 0, size: 8 };
            let entries = || Slots {
                ty,
                offset: 0,
                stride: 1,
                count: 1,
            };
            let tree = Tree {
                len: Slot { ty, offset: 0, size: 2 },
                keys: entries(),
                values: entries(),
                edges: Some((
                    Slots {
                        ty,
                        offset: 2,
                        stride: 8,
                        count: 2,
                    },
                    pointer,
                )),
            };
            let error = tree
                .visit_entries(node, 1, 0, 1, formatter, &mut |_, _| panic!("invalid node"))
                .unwrap_err();
            assert_eq!(error, reason);
        });
    }
}

/// A height-1 tree: a root with one entry over two leaves with one entry each.
fn three_entry_tree(test: impl FnOnce(&Tree, Address, &mut ValueFormatter<'_>))
{
    let base = Address::new(0x1000);
    let mut bytes = vec![0; 0x300];
    bytes[0] = 1;
    bytes[2..10].copy_from_slice(&0x1100_u64.to_le_bytes());
    bytes[10..18].copy_from_slice(&0x1200_u64.to_le_bytes());
    bytes[0x100] = 1;
    bytes[0x200] = 1;
    with_mock_memory(base, bytes, |ty, formatter| {
        let entries = || Slots {
            ty,
            offset: 0,
            stride: 1,
            count: 1,
        };
        let tree = Tree {
            len: Slot { ty, offset: 0, size: 2 },
            keys: entries(),
            values: entries(),
            edges: Some((
                Slots {
                    ty,
                    offset: 2,
                    stride: 8,
                    count: 2,
                },
                Slot { ty, offset: 0, size: 8 },
            )),
        };
        test(&tree, base, formatter);
    });
}

#[test]
fn btree_page_skips_entries_before_start_without_visiting_them()
{
    // Key order: the first leaf, the root, the second leaf.
    for (skip, key) in [(0, 0x1100), (1, 0x1000), (2, 0x1200)] {
        three_entry_tree(|tree, root, formatter| {
            let mut keys = Vec::new();
            tree.visit_entries(root, 1, skip, 1, formatter, &mut |entry, _| {
                keys.push(entry.key.address.value());
                Ok(false)
            })
            .expect("a page");
            assert_eq!(keys, vec![key], "skip {skip}");
        });
    }
}

#[test]
fn btree_walk_stops_at_its_node_budget()
{
    three_entry_tree(|tree, root, formatter| {
        let error = tree
            .walk_entries(root, 1, 2, 1, 2, formatter, &mut |_, _| panic!("past the budget"))
            .unwrap_err();
        assert!(error.contains("B-tree traversal limit"), "{error}");
    });
}

fn byte_table(control: Address, buckets: u64, ty: TypeId) -> HashTable
{
    HashTable {
        control,
        buckets,
        stride: 1,
        key: Slot { ty, offset: 0, size: 1 },
        value: None,
    }
}

#[test]
fn hash_page_seeks_past_the_buckets_before_start()
{
    let control = Address::new(0x1000);
    // Occupied buckets 1, 4, 5 and 7.
    let controls = [0xff, 0x01, 0x80, 0xff, 0x02, 0x03, 0xff, 0x04];
    with_mock_memory(control, controls, |ty, formatter| {
        let table = byte_table(control, 8, ty);
        let keys: Vec<_> = table
            .page(1, 2, formatter)
            .expect("a page")
            .into_iter()
            .map(|entry| entry.key.address.value())
            .collect();
        // Bucket `b`'s entry sits `b + 1` strides before the control bytes.
        assert_eq!(keys, vec![0x1000 - 5, 0x1000 - 6]);
        let error = table.page(3, 2, formatter).err().expect("only four occupied");
        assert_eq!(error, "hash table has fewer occupied buckets than its count");
    });
}

#[test]
fn hash_page_beyond_its_scan_budget_is_an_error_not_a_short_page()
{
    let control = Address::new(0x10_0000);
    let mut controls = vec![0xff; usize::try_from(MAX_SEEK_CONTROL_BYTES).unwrap()];
    controls[0] = 0;
    with_mock_memory(control, controls, |ty, formatter| {
        let table = byte_table(control, MAX_SEEK_CONTROL_BYTES * 2, ty);
        let error = table.page(1, 1, formatter).err().expect("past the budget");
        assert!(error.contains("hash table traversal limit"), "{error}");
    });
}

#[test]
fn an_entry_reads_its_key_and_value_once()
{
    use gimli::constants::{DW_AT_byte_size, DW_AT_encoding, DW_AT_name, DW_ATE_unsigned, DW_TAG_base_type};
    use gimli::write::{AttributeValue, DwarfUnit};

    use crate::values::format::FormatOptions;
    use crate::values::location::tests::{encoding, synthetic_dwarf};

    let endian = RunTimeEndian::Little;
    let mut unit = DwarfUnit::new(encoding(4));
    let byte = unit.unit.add(unit.unit.root(), DW_TAG_base_type);
    let ty = unit.unit.get_mut(byte);
    ty.set(DW_AT_name, AttributeValue::String(b"u8".to_vec()));
    ty.set(DW_AT_encoding, AttributeValue::Encoding(DW_ATE_unsigned));
    ty.set(DW_AT_byte_size, AttributeValue::Data1(1));
    let types = TypeTable::build(synthetic_dwarf(unit, endian), endian);
    let byte = types.type_named("u8").expect("byte type");

    // A `(u8, u8)` bucket holding `7: 9`.
    let bucket = Address::new(0x1000);
    let mut reads = Vec::new();
    let texts = {
        let mut read = |address: Address, len: usize| {
            reads.push((address, len));
            let bytes = [7, 9];
            let offset = usize::try_from(address.value() - bucket.value()).expect("offset");
            Ok(bytes[offset..offset + len].to_vec())
        };
        let mut formatter = ValueFormatter::reading(&types, endian, FormatOptions::default(), &mut read);
        let entry = Entry {
            key: Location {
                ty: byte,
                address: bucket,
            },
            value: Some(Location {
                ty: byte,
                address: bucket + 1,
            }),
        };
        entry.prefetch(&mut formatter);
        [
            formatter.format_at(byte, entry.key.address),
            formatter.format_at(byte, bucket + 1),
        ]
    };
    assert_eq!(texts, ["7", "9"]);
    // One read of the bucket instead of one for the key and one for the value.
    assert_eq!(reads, [(bucket, 2)]);
}
