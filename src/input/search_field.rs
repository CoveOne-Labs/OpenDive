#[cfg(target_os="macos")]
mod macos;
#[cfg(target_os="macos")]
pub(crate) use macos::{visible_tabs,SearchField};
#[cfg(target_os="windows")]
use super::{executor::current_browser,pointer_guard::WindowStamp};
#[cfg(target_os="windows")]
use windows::{core::BSTR,Win32::{System::Com::*,UI::Accessibility::*}};
#[cfg(target_os="windows")]
struct Apartment;
#[cfg(target_os="windows")]
impl Drop for Apartment {fn drop(&mut self){unsafe{CoUninitialize()}}}

#[cfg(target_os="windows")]
pub(crate) struct SearchField {
    client:IUIAutomation2,
    element:IUIAutomationElement,
    pattern:IUIAutomationValuePattern,
    root:WindowStamp,
    _com:Apartment
}

fn search_name(name:&str,role:&str,class:&str,id:&str,tab:&str)->bool{
    if class.to_lowercase().contains("omnibox"){return false}
    let id=id.to_ascii_lowercase();
    let label=name.trim().to_lowercase();
    let ntp=matches!(tab,"new tab - google chrome"|"新标签页 - google chrome"|"新增分頁 - google chrome"|"新分頁 - google chrome");
    role.eq_ignore_ascii_case("searchbox")
        || (ntp && matches!(id.as_str(),"input"|"realbox"|"searchbox"))
        || matches!(id.as_str(),"searchbox"|"search-input"|"searchboxinput"|"search-input-box"|"search_form_input")
        || matches!(label.as_str(),"ask google"|"询问 google"|"问问 google"|"search"|"google search"|"search google"|"搜索"|"搜索框"|"搜索字词"|"百度搜索"|"搜寻"|"搜尋")
}
#[cfg(target_os="windows")]
impl SearchField {
    // Labels only predict whether we can skip a visual model call.
    pub fn focused()->Option<Self>{Self::read_focus(true)}
    pub fn editor()->Option<Self>{Self::read_focus(false)}
    fn read_focus(probe:bool)->Option<Self>{
        let root=current_browser()?;
        unsafe{
            CoInitializeEx(None,COINIT_MULTITHREADED).ok().ok()?;
            let com=Apartment;
            let client:IUIAutomation2=CoCreateInstance(&CUIAutomation8,None,CLSCTX_INPROC_SERVER).ok()?;
            client.SetConnectionTimeout(220).ok()?;
            client.SetTransactionTimeout(250).ok()?;
            let element=client.GetFocusedElement().ok()?;
            let kind=element.CurrentControlType().ok()?;
            if kind!=UIA_EditControlTypeId && kind!=UIA_ComboBoxControlTypeId{return None}
            if probe {
                let name=element.CurrentName().unwrap_or_default().to_string();
                let role=element.CurrentAriaRole().unwrap_or_default().to_string();
                let class=element.CurrentClassName().unwrap_or_default().to_string();
                let id=element.CurrentAutomationId().unwrap_or_default().to_string();
                if !search_name(&name,&role,&class,&id,&super::executor::window_title_norm(root.hwnd())){
                    crate::core::logx::info("FIELD","no early search match; use visual plan");
                    return None
                }
            }
            let pattern:IUIAutomationValuePattern=element.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
            let field=Self{client,element,pattern,root,_com:com};
            field.valid().then_some(field)
        }
    }
    pub fn valid(&self)->bool{
        unsafe{
            let el=&self.element;
            let Ok(focus)=self.client.GetFocusedElement() else{return false};
            if !self.client.CompareElements(el,&focus).is_ok_and(|x|x.as_bool())
                || !el.CurrentHasKeyboardFocus().is_ok_and(|x|x.as_bool())
                || !el.CurrentIsPassword().is_ok_and(|x|!x.as_bool())
                || !el.CurrentIsEnabled().is_ok_and(|x|x.as_bool())
                || !el.CurrentIsOffscreen().is_ok_and(|x|!x.as_bool())
                || !self.pattern.CurrentIsReadOnly().is_ok_and(|x|!x.as_bool())
                || el.CurrentProcessId().ok()!=Some(self.root.pid as i32){return false}
            let Ok(r)=el.CurrentBoundingRectangle() else{return false};
            let [l,t,right,bottom]=self.root.rect;
            r.left>=l && r.top>=t && r.right<=right && r.bottom<=bottom && r.right>r.left && r.bottom>r.top
                && current_browser().as_ref()==Some(&self.root)
        }
    }
    pub fn contains(&self,point:(i32,i32))->bool{
        unsafe{self.element.CurrentBoundingRectangle().is_ok_and(|r|point.0>=r.left && point.0<r.right && point.1>=r.top && point.1<r.bottom)}
    }
    pub fn matches(&self,text:&str)->bool{
        self.valid() && unsafe{self.pattern.CurrentValue().is_ok_and(|v|v.to_string()==text)}
    }
    pub fn set(&self,text:&str)->bool{
        self.valid() && unsafe{self.pattern.SetValue(&BSTR::from(text)).is_ok()}
    }
}
#[test]
fn only_search_fields(){
    assert!(search_name("Search","combobox","gLFyf","",""));
    assert!(search_name("Ask Google","combobox","","input","new tab - google chrome"));
    assert!(search_name("untranslated","combobox","","input","new tab - google chrome"));
    assert!(search_name("","searchbox","","",""));
    assert!(search_name("","","","search-input",""));
    assert!(!search_name("Search","searchbox","OmniboxViewViews","",""));
    assert!(!search_name("Message","textbox","","input","chat"));
    assert!(!search_name("","textbox","","input",""));
}

#[cfg(target_os="windows")]
#[test]
#[ignore="requires isolated Chrome local fixture"]
fn chrome_edit_smoke(){
    let seed=std::env::var("OPENDIVE_TEST_SEED").unwrap();
    assert!(seed.starts_with("OpenDiveFixture-") && seed.len()>28);
    if std::env::var_os("OPENDIVE_UNKNOWN_LABEL").is_some(){assert!(SearchField::focused().is_none())}
    let f=SearchField::editor().expect("no editable web search field");
    assert!(f.matches(&seed));
    assert!(f.set("1024游戏"));
    std::thread::sleep(std::time::Duration::from_millis(140));
    assert!(f.matches("1024游戏"));
}

#[cfg(target_os="windows")]
#[test]
#[ignore="requires isolated new tab test profile"]
fn chrome_ntp_smoke(){
    let pid:u32=std::env::var("OPENDIVE_TEST_NTP_PID").unwrap().parse().unwrap();
    let browser=current_browser().expect("browser foreground");
    assert_eq!(browser.pid,pid);
    let f=SearchField::focused().expect("native new tab input");
    assert_eq!(f.root.pid,pid);
    assert!(f.matches(""));
    assert!(f.set("1024游戏"));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(f.matches("1024游戏"));
}

// Collect only the top browser tab row, never a page's own tab controls.
#[cfg(target_os="windows")]
pub fn visible_tabs(ox:i32,oy:i32,w:i32,h:i32)->Option<serde_json::Value>{
    if w<=0 || h<=0{return None}
    let root=current_browser()?;
    unsafe{
        CoInitializeEx(None,COINIT_MULTITHREADED).ok().ok()?;
        let _com=Apartment;
        let client:IUIAutomation2=CoCreateInstance(&CUIAutomation8,None,CLSCTX_INPROC_SERVER).ok()?;
        client.SetConnectionTimeout(200).ok()?;
        client.SetTransactionTimeout(240).ok()?;
        let win=client.ElementFromHandle(windows::Win32::Foundation::HWND(root.hwnd() as _)).ok()?;
        let title=win.CurrentName().ok()?.to_string();
        let cond=client.CreatePropertyCondition(UIA_ControlTypePropertyId,&windows::Win32::System::Variant::VARIANT::from(UIA_TabItemControlTypeId.0)).ok()?;
        let list=win.FindAll(TreeScope_Descendants,&cond).ok()?;
        let mut items=Vec::new();
        for i in 0..list.Length().ok()?.min(80){
            let Ok(el)=list.GetElement(i) else{continue};
            let Ok(r)=el.CurrentBoundingRectangle() else{continue};
            if r.top>root.rect[1]+70 || r.bottom>root.rect[1]+110 || r.right-r.left<12 || r.bottom<=r.top || el.CurrentIsOffscreen().ok()?.as_bool(){continue}
            let x=(r.left+r.right)/2-ox;let y=(r.top+r.bottom)/2-oy;
            if x<0 || x>=w || y<0 || y>=h{continue}
            let active=el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId).ok()
                .and_then(|p|p.CurrentIsSelected().ok()).is_some_and(|b|b.as_bool());
            let label:String=el.CurrentName().unwrap_or_default().to_string().chars().filter(|c|!c.is_control()).take(24).collect();
            items.push((x*1000/w,y*1000/h,active,label));
        }
        items.sort_by_key(|q|q.0);
        if items.is_empty()||items.len()>48||current_browser().as_ref()!=Some(&root)||win.CurrentName().ok()?.to_string()!=title{return None}
        Some(serde_json::json!({"title":title,"items":items}))
    }
}
#[cfg(target_os="windows")]
#[test]
#[ignore="requires isolated Chrome with a visible native tab"]
fn tab_geometry_smoke(){
    let pid:u32=std::env::var("OPENDIVE_TEST_NTP_PID").unwrap().parse().unwrap();
    let b=current_browser().unwrap();assert_eq!(b.pid,pid);
    let [l,t,r,d]=b.rect;
    let tabs=visible_tabs(l,t,r-l,d-t).unwrap();
    let arr=tabs["items"].as_array().unwrap();
    assert!(arr.iter().any(|v|v[2]==true));
    assert!(arr.windows(2).all(|a|a[0][0].as_i64()<a[1][0].as_i64()));
}
