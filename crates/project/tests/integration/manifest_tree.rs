mod path_trie {
    use std::{collections::BTreeSet, ops::ControlFlow};

    use util::rel_path::rel_path;

    use project::manifest_tree::path_trie::*;

    #[test]
    fn test_insert_and_lookup() {
        let mut trie = RootPathTrie::<()>::new();
        trie.insert(
            &TriePath::new(rel_path("a/b/c")),
            (),
            LabelPresence::Present,
        );

        trie.walk(&TriePath::new(rel_path("a/b/c")), &mut |path, nodes| {
            assert_eq!(nodes.get(&()), Some(&LabelPresence::Present));
            assert_eq!(path.as_unix_str(), "a/b/c");
            ControlFlow::Continue(())
        });
        trie.insert(
            &TriePath::new(rel_path("a")),
            (),
            LabelPresence::KnownAbsent,
        );

        let mut visited_paths = BTreeSet::new();
        trie.walk(&TriePath::new(rel_path("a/b/c")), &mut |path, nodes| {
            if path.as_unix_str() == "a/b/c" {
                assert_eq!(visited_paths, BTreeSet::from_iter([rel_path("a").into()]));
                assert_eq!(nodes.get(&()), Some(&LabelPresence::Present));
            } else if path.as_unix_str() == "a" {
                assert!(visited_paths.is_empty());
                assert_eq!(nodes.get(&()), Some(&LabelPresence::KnownAbsent));
            } else {
                panic!("Unknown path");
            }
            assert!(visited_paths.insert(path.clone()));
            ControlFlow::Continue(())
        });

        let mut visited_paths = BTreeSet::new();
        trie.walk(
            &TriePath::new(rel_path("a/b/c/d/e/f/g")),
            &mut |path, nodes| {
                if path.as_unix_str() == "a/b/c" {
                    assert_eq!(visited_paths, BTreeSet::from_iter([rel_path("a").into()]));
                    assert_eq!(nodes.get(&()), Some(&LabelPresence::Present));
                } else if path.as_unix_str() == "a" {
                    assert!(visited_paths.is_empty());
                    assert_eq!(nodes.get(&()), Some(&LabelPresence::KnownAbsent));
                } else {
                    panic!("Unknown path");
                }
                assert!(visited_paths.insert(path.clone()));
                ControlFlow::Continue(())
            },
        );

        let mut visited_paths = BTreeSet::new();
        trie.walk(&TriePath::new(rel_path("a/b/c")), &mut |path, nodes| {
            if path.as_unix_str() == "a" {
                assert!(visited_paths.is_empty());
                assert_eq!(nodes.get(&()), Some(&LabelPresence::KnownAbsent));
            } else {
                panic!("Unknown path");
            }
            assert!(visited_paths.insert(path.clone()));
            ControlFlow::Break(())
        });
        assert_eq!(visited_paths.len(), 1);

        trie.insert(
            &TriePath::new(rel_path("a/b")),
            (),
            LabelPresence::KnownAbsent,
        );
        let mut visited_paths = BTreeSet::new();
        trie.walk(&TriePath::new(rel_path("a/b/c")), &mut |path, _nodes| {
            assert!(visited_paths.insert(path.clone()));
            ControlFlow::Continue(())
        });
        assert_eq!(visited_paths.len(), 3);
        trie.remove(&TriePath::new(rel_path("a/b")));
        let mut visited_paths = BTreeSet::new();
        trie.walk(&TriePath::new(rel_path("a/b/c")), &mut |path, _nodes| {
            assert!(visited_paths.insert(path.clone()));
            ControlFlow::Continue(())
        });
        assert_eq!(visited_paths.len(), 1);
        assert_eq!(
            visited_paths.into_iter().next().unwrap(),
            rel_path("a").into()
        );
    }

    #[test]
    fn path_to_a_root_can_contain_multiple_known_nodes() {
        let mut trie = RootPathTrie::<()>::new();
        trie.insert(&TriePath::new(rel_path("a/b")), (), LabelPresence::Present);
        trie.insert(&TriePath::new(rel_path("a")), (), LabelPresence::Present);
        let mut visited_paths = BTreeSet::new();
        trie.walk(&TriePath::new(rel_path("a/b/c")), &mut |path, nodes| {
            assert_eq!(nodes.get(&()), Some(&LabelPresence::Present));
            if path.as_unix_str() != "a" && path.as_unix_str() != "a/b" {
                panic!("Unexpected path: {}", path.as_unix_str());
            }
            assert!(visited_paths.insert(path.clone()));
            ControlFlow::Continue(())
        });
        assert_eq!(visited_paths.len(), 2);
    }
}
