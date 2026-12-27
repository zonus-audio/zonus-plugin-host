//! lilv's world, holding one bundle, and what the host reads from it: plug-ins, their ports.

use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use zonus_lv2_sys::*;
use zonus_plugin_api::{PluginError, PluginResult};

/// A node the caller owns.
pub(crate) struct Node(pub *mut LilvNode);

impl Drop for Node {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { lilv_node_free(self.0) };
        }
    }
}

impl Node {
    pub fn ptr(&self) -> *const LilvNode {
        self.0
    }

    pub fn is_null(&self) -> bool {
        self.0.is_null()
    }
}

/// A node's text: a URI, a string, or a number's lexical form.
pub(crate) fn text(n: *const LilvNode) -> String {
    if n.is_null() {
        return String::new();
    }
    let s = unsafe { lilv_node_as_string(n) };
    if s.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned()
    }
}

/// The local path of a `file:` URI node.
pub(crate) fn file_path(n: *const LilvNode) -> Option<PathBuf> {
    if n.is_null() {
        return None;
    }
    let p = unsafe { lilv_file_uri_parse(lilv_node_as_uri(n), std::ptr::null_mut()) };
    if p.is_null() {
        return None;
    }
    let path = PathBuf::from(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned());
    unsafe { lilv_free(p.cast()) };
    Some(path)
}

/// A world that knows one bundle (an instance's own, or the one a scan reads): plug-ins are
/// self-contained, and a world per bundle keeps one broken bundle from touching another.
pub(crate) struct World {
    ptr: *mut LilvWorld,
}

impl Drop for World {
    fn drop(&mut self) {
        unsafe { lilv_world_free(self.ptr) };
    }
}

impl World {
    pub fn with_bundle(bundle: &Path) -> PluginResult<World> {
        if !bundle.join("manifest.ttl").is_file() {
            return Err(PluginError::NotFound(format!(
                "{}: not an LV2 bundle (no manifest.ttl)",
                bundle.display()
            )));
        }
        let ptr = unsafe { lilv_world_new() };
        let world = World { ptr };
        let mut dir = bundle.to_string_lossy().into_owned();
        if !dir.ends_with('/') {
            dir.push('/');
        }
        let dir = CString::new(dir).map_err(|_| PluginError::NotFound("bad path".into()))?;
        let uri = Node(unsafe { lilv_new_file_uri(ptr, std::ptr::null(), dir.as_ptr()) });
        unsafe { lilv_world_load_bundle(ptr, uri.ptr()) };
        Ok(world)
    }

    pub fn ptr(&self) -> *mut LilvWorld {
        self.ptr
    }

    pub fn uri(&self, uri: &CStr) -> Node {
        Node(unsafe { lilv_new_uri(self.ptr, uri.as_ptr()) })
    }

    /// One of the LV2 headers' URI constants as a node.
    pub fn node(&self, uri: &'static [u8]) -> Node {
        self.uri(zonus_lv2_sys::uri(uri))
    }

    /// The plug-ins this world's bundle describes.
    pub fn plugins(&self) -> Vec<*const LilvPlugin> {
        let all = unsafe { lilv_world_get_all_plugins(self.ptr) };
        let mut found = Vec::new();
        let mut it = unsafe { lilv_plugins_begin(all) };
        while !unsafe { lilv_plugins_is_end(all, it) } {
            found.push(unsafe { lilv_plugins_get(all, it) });
            it = unsafe { lilv_plugins_next(all, it) };
        }
        found
    }

    pub fn plugin(&self, uri: &str) -> Option<*const LilvPlugin> {
        let c = CString::new(uri).ok()?;
        let node = self.uri(&c);
        let all = unsafe { lilv_world_get_all_plugins(self.ptr) };
        let p = unsafe { lilv_plugins_get_by_uri(all, node.ptr()) };
        (!p.is_null()).then_some(p)
    }

    /// Every value of `subject predicate ?`.
    pub fn values(&self, subject: *const LilvNode, predicate: &'static [u8]) -> Vec<String> {
        let pred = self.node(predicate);
        let nodes =
            unsafe { lilv_world_find_nodes(self.ptr, subject, pred.ptr(), std::ptr::null()) };
        let out = nodes_text(nodes);
        unsafe { lilv_nodes_free(nodes) };
        out
    }

    /// Every value of `subject predicate ?`, as nodes (a blank node has no text to go by).
    pub fn nodes(&self, subject: *const LilvNode, predicate: &'static [u8]) -> Vec<Node> {
        let pred = self.node(predicate);
        let nodes =
            unsafe { lilv_world_find_nodes(self.ptr, subject, pred.ptr(), std::ptr::null()) };
        let mut out = Vec::new();
        if !nodes.is_null() {
            let mut it = unsafe { lilv_nodes_begin(nodes) };
            while !unsafe { lilv_nodes_is_end(nodes, it) } {
                out.push(Node(unsafe {
                    lilv_node_duplicate(lilv_nodes_get(nodes, it))
                }));
                it = unsafe { lilv_nodes_next(nodes, it) };
            }
            unsafe { lilv_nodes_free(nodes) };
        }
        out
    }

    /// The first value of `subject predicate ?`.
    pub fn value(&self, subject: *const LilvNode, predicate: &'static [u8]) -> Option<Node> {
        let pred = self.node(predicate);
        let n = Node(unsafe { lilv_world_get(self.ptr, subject, pred.ptr(), std::ptr::null()) });
        (!n.is_null()).then_some(n)
    }
}

pub(crate) fn nodes_text(nodes: *const LilvNodes) -> Vec<String> {
    let mut out = Vec::new();
    if nodes.is_null() {
        return out;
    }
    let mut it = unsafe { lilv_nodes_begin(nodes) };
    while !unsafe { lilv_nodes_is_end(nodes, it) } {
        out.push(text(unsafe { lilv_nodes_get(nodes, it) }));
        it = unsafe { lilv_nodes_next(nodes, it) };
    }
    out
}
